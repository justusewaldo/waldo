//! Finds and runs the AI behind Waldo: either a local CLI harness signed in to
//! the person's plan (Claude Code, Antigravity CLI, or Codex), or a direct
//! API key via [`crate::keys`] and [`crate::direct`].
//!
//! When running through a local CLI harness, this module builds one run with
//! Waldo as its only MCP server, drops API keys from the child environment so
//! a CLI run stays on the person's subscription plan, and parses its stream
//! into [`Ev`] events. The bar and `waldo do` share it.

pub use crate::acp::{AcpSpec, DiscoveredModel, ThinkingCapability};
pub use crate::discovery::{DiscoveredHarness, InterfaceKind};
pub use crate::keys::{
    api_key, choose_model_for, choose_model_for_id, choose_thinking_for, choose_thinking_for_id,
    chosen_model_for, chosen_model_for_id, chosen_thinking_for, chosen_thinking_for_id, clear_key,
    default_model, default_thinking, discovered_models_for, discovered_models_from_snapshot,
    dynamic_default_model, env_key, key_source, keys_file, mask_key, model_label, models_for,
    providers_file, resolve_model, resolve_thinking, set_key, short_model_label, stored_key,
    thinking_capability_for, thinking_levels_for, ModelSpec, Thinking,
};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

/// Added to the agent's own instructions for runs started from Waldo.
pub const PROMPT: &str = "You were started from Waldo on the user's Mac. The user typed this task into Waldo \
and watches Waldo do it on screen. Strictly use only Waldo's MCP tools (see, click, type, key, scroll, drag, app, \
wait, run, and confirm) for every step. Never run shell or terminal commands (such as run_command, Bash, or osascript), never \
search or read local files to find apps or user data, and never open a browser of your own. To see what apps are \
running or to open an app, use the waldo app tool and the waldo see tool. Batch predictable sequences with `run` \
(up to 20 ordered steps in one call, using `wait` across app launches, page loads, and dialogs) or pass `ids` or \
`labels` to `click`, or `id`/`label`/`x,y` + `clear` + `enter` to `type` instead of calling see after every single \
action. Short plain sentences you write appear next to Waldo, so do not use Markdown. Only write a short status \
sentence when starting a major phase, not before every single click. End with a few plain sentences: what you did \
and what you saw, not how you did it.";

/// Added for agents that reach Waldo's tools as the tools of an MCP server.
const SERVER: &str = "Waldo's tools are on the MCP server named waldo: see, click, type, key, scroll, drag, \
app, wait, run, and confirm. Strictly use only these Waldo tools to see and drive the Mac. Never call run_command, Bash, \
or any shell tool, never use file search or directory tools to inspect the Mac, and do not open a browser of your \
own.\n\
\n\
Fast calling rules for call_mcp_tool (ServerName: \"waldo\"):\n\
- The full schemas for all 10 Waldo tools are given below. Call call_mcp_tool directly right away. Do NOT call read_file on ~/.gemini/antigravity-cli/mcp/waldo/*.json before calling a tool.\n\
- When see returns a numbered element list that already contains the target button, field, or text, act on its id or label immediately. Only call read_file on an offloaded media_N.jpg screenshot when you need visual layout or coordinates not present in the element list.\n\
- When checking controls or values in an accessibility-friendly window, pass \"screenshot\": false to see so no image is captured or offloaded.\n\
- Prefer `run` to execute predictable multi-step flows (up to 20 steps) in a SINGLE MCP call, using `wait` across transitions and `see_on_end`/`see_on_error`.\n\
- When clicking multiple buttons or controls in sequence in the same window, pass \"ids\": [id1, id2, ...] or \"labels\": [\"label1\", \"label2\", ...] in a SINGLE click call so all of them execute in one tool call.\n\
\n\
Tool arguments for call_mcp_tool (ServerName: \"waldo\"):\n\
- see: { app?: string, filter?: string, max?: integer, elements?: boolean, screenshot?: boolean, menubar?: boolean, display?: integer, zoom?: [x,y,w,h] }\n\
- click: { id?: integer, ids?: [integer], label?: string, labels?: [string], role?: string, x?: number, y?: number, app?: string, button?: \"left\"|\"right\"|\"middle\", count?: integer, modifiers?: [\"cmd\"|\"shift\"|\"alt\"|\"ctrl\"], mouse?: boolean }\n\
- type: { text: string, id?: integer, label?: string, role?: string, x?: number, y?: number, app?: string, clear?: boolean, enter?: boolean, set?: boolean }\n\
- key: { keys: string | [string], app?: string, repeat?: integer }\n\
- scroll: { dy?: integer, dx?: integer, id?: integer, label?: string, role?: string, x?: number, y?: number, app?: string }\n\
- drag: { from: { id?: integer, label?: string, x?: number, y?: number }, to: { id?: integer, label?: string, x?: number, y?: number } }\n\
- app: { action: \"list\"|\"open\"|\"activate\"|\"hide\"|\"quit\", name?: string, target?: string, background?: boolean }\n\
- wait: { app?: string, front?: boolean, window?: string, url?: string, label?: string, role?: string, absent?: boolean, change?: boolean, timeout_ms?: integer }\n\
- run: { steps: [{ tool: string, args?: object, expect_change?: boolean }], see_on_end?: \"none\"|\"elements\"|\"screenshot\", see_on_error?: \"none\"|\"elements\"|\"screenshot\", app?: string }\n\
- confirm: { gate: \"money\"|\"sending\"|\"passwords\"|\"destructive\", summary: string }";

/// Environment variables that would send a Claude Code run to a paid API
/// account instead of the person's plan. The bar drops them too.
pub const API_KEYS: &[&str] = &["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"];

/// What `waldo do` says when there is no AI to run on.
pub const NONE: &str = "Waldo runs on Claude Code or Antigravity CLI, with the login you already have. Neither is on this computer. Get Claude Code \
at https://code.claude.com/docs/en/setup or Antigravity CLI at https://antigravity.google/cli, and sign in. Or use an API key: \
Bring Your Own API Key in Waldo's menu under Settings, Runs On, or `waldo key`.";

/// Where to change the AI, for the end of a message about one that cannot run.
const ELSE: &str = "Or pick another AI in Waldo's menu under Settings, Runs On, or with `waldo use`.";

/// The rule that lets a headless Antigravity CLI run use Waldo's tools.
pub const AGY_RULE: &str = "mcp(waldo/*)";

/// The default Antigravity CLI base model; thinking level is passed separately via `--effort`.
pub const AGY_MODEL: &str = "gemini-4-neon";

/// The platforms a task can run on: major lab plans via CLI/ACP or direct API keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Agent {
    /// Anthropic Claude (Claude Code on a Claude plan, or Anthropic API key).
    Claude,
    /// Google Gemini (Antigravity CLI on a Google AI plan, or Gemini API key).
    Gemini,
    /// OpenCode via Agent Client Protocol (ACP).
    OpenCode,
    /// OpenAI Codex / GPT (Codex on a ChatGPT plan, or OpenAI API key).
    Codex,
    /// xAI Grok (xAI API key).
    Grok,
    /// Groq LPU ultra-fast inference (Groq API key).
    Groq,
    /// OpenRouter universal model router (OpenRouter API key).
    OpenRouter,
}

impl Agent {
    /// All supported platforms, in the order Waldo tries them when the person
    /// has made no pick (see [`Standing`]). Claude Code goes before Antigravity
    /// CLI: a run of it can be given Waldo as its only MCP server, and needs no
    /// change to the person's own settings. Antigravity CLI also loads their
    /// other servers, and needs a rule in their settings.
    pub const ALL: [Agent; 7] = [
        Agent::Claude,
        Agent::Gemini,
        Agent::OpenCode,
        Agent::Codex,
        Agent::Grok,
        Agent::Groq,
        Agent::OpenRouter,
    ];

    /// Its word in `waldo use`, `waldo key`, `--with`, and JSON.
    pub fn id(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Gemini => "gemini",
            Agent::OpenCode => "opencode",
            Agent::Codex => "codex",
            Agent::Grok => "grok",
            Agent::Groq => "groq",
            Agent::OpenRouter => "openrouter",
        }
    }

    /// Reads the names a person might use for one.
    pub fn parse(word: &str) -> Option<Agent> {
        match word.trim().to_lowercase().replace(' ', "-").as_str() {
            "claude" | "claude-code" | "anthropic" => Some(Agent::Claude),
            "gemini" | "google" | "google-ai" | "antigravity" | "antigravity-cli" | "agy" | "gemini-cli" => Some(Agent::Gemini),
            "opencode" | "open-code" | "oc" => Some(Agent::OpenCode),
            "codex" | "chatgpt" | "openai" | "gpt" => Some(Agent::Codex),
            "grok" | "xai" | "x.ai" | "x-ai" => Some(Agent::Grok),
            "groq" | "groq-cloud" | "lpu" => Some(Agent::Groq),
            "openrouter" | "open-router" | "or" => Some(Agent::OpenRouter),
            _ => None,
        }
    }

    /// The name people know it by: Claude, Gemini, OpenCode, ChatGPT, Grok, Groq, or OpenRouter.
    pub fn brand(self) -> &'static str {
        match self {
            Agent::Claude => "Claude",
            Agent::Gemini => "Gemini",
            Agent::OpenCode => "OpenCode",
            Agent::Codex => "ChatGPT",
            Agent::Grok => "Grok",
            Agent::Groq => "Groq",
            Agent::OpenRouter => "OpenRouter",
        }
    }

    /// The agent, as the box names it: "via Claude Code" or "via xAI Grok".
    pub fn name(self) -> &'static str {
        match self {
            Agent::Claude => "Claude Code",
            Agent::Gemini => "Antigravity CLI",
            Agent::OpenCode => "OpenCode",
            Agent::Codex => "Codex",
            Agent::Grok => "xAI Grok",
            Agent::Groq => "Groq LPU",
            Agent::OpenRouter => "OpenRouter",
        }
    }

    /// The runner name when active (distinguishes direct API key runs from CLI/ACP runs).
    pub fn active_name(self) -> &'static str {
        if api_key(self).is_some() {
            match self {
                Agent::Claude => "Claude API",
                Agent::Gemini => "Gemini API",
                Agent::OpenCode => "OpenCode",
                Agent::Codex => "OpenAI API",
                Agent::Grok => "xAI Grok",
                Agent::Groq => "Groq LPU",
                Agent::OpenRouter => "OpenRouter",
            }
        } else {
            self.name()
        }
    }

    /// The plan that pays, as in "on your Claude plan".
    pub fn plan(self) -> &'static str {
        match self {
            Agent::Claude => "Claude",
            Agent::Gemini => "Google AI",
            Agent::OpenCode => "OpenCode",
            Agent::Codex => "ChatGPT",
            Agent::Grok => "xAI key",
            Agent::Groq => "Groq key",
            Agent::OpenRouter => "OpenRouter key",
        }
    }

    /// What the box badge shows for this agent right now, including model and thinking.
    pub fn active_plan(self) -> String {
        let has_key = api_key(self).is_some();
        let direct_mode = has_key || !self.has_cli();
        let base = if has_key && self == Agent::Codex {
            "OpenAI"
        } else {
            self.brand()
        };
        let model = self.resolve_model(None, direct_mode);
        let label = short_model_label(self, &model);
        let thinking = self.resolve_thinking(None);
        let levels = thinking_levels_for(self, &model, direct_mode);
        if thinking == Thinking::Off || levels.is_empty() {
            format!("{base} · {label}")
        } else {
            format!("{base} · {label} · {}", thinking.label())
        }
    }

    /// The command it runs as when using a CLI or ACP harness.
    pub fn command(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Gemini => "agy",
            Agent::OpenCode => "opencode",
            Agent::Codex => "codex",
            Agent::Grok => "grok",
            Agent::Groq => "groq",
            Agent::OpenRouter => "openrouter",
        }
    }

    /// True if this platform has a local subscription CLI or ACP harness.
    pub fn has_cli(self) -> bool {
        matches!(self, Agent::Claude | Agent::Gemini | Agent::OpenCode | Agent::Codex)
    }

    /// Where to get the CLI or API key.
    pub fn install_url(self) -> &'static str {
        match self {
            Agent::Claude => "https://code.claude.com/docs/en/setup",
            Agent::Gemini => "https://antigravity.google/cli",
            Agent::OpenCode => "https://opencode.ai",
            Agent::Codex => "https://developers.openai.com/codex/cli",
            Agent::Grok => "https://console.x.ai",
            Agent::Groq => "https://console.groq.com/keys",
            Agent::OpenRouter => "https://openrouter.ai/keys",
        }
    }

    /// Where to create an API key for this provider.
    pub fn key_url(self) -> &'static str {
        match self {
            Agent::Claude => "https://console.anthropic.com/settings/keys",
            Agent::Gemini => "https://aistudio.google.com/apikey",
            Agent::OpenCode => "https://opencode.ai/docs/providers",
            Agent::Codex => "https://platform.openai.com/api-keys",
            Agent::Grok => "https://console.x.ai",
            Agent::Groq => "https://console.groq.com/keys",
            Agent::OpenRouter => "https://openrouter.ai/keys",
        }
    }

    /// How to sign in or set a key, in a sentence.
    pub fn sign_in(self) -> &'static str {
        match self {
            Agent::Claude => "Sign in with claude auth login, or set a key with waldo key claude <KEY>.",
            Agent::Gemini => "Sign in with agy login, or set a key with waldo key gemini <KEY>.",
            Agent::OpenCode => "Install opencode and sign in with opencode auth login.",
            Agent::Codex => "Sign in with codex login, or set a key with waldo key openai <KEY>.",
            Agent::Grok => "Set an xAI key with waldo key grok <KEY>.",
            Agent::Groq => "Set a Groq key with waldo key groq <KEY>.",
            Agent::OpenRouter => "Set an OpenRouter key with waldo key openrouter <KEY>.",
        }
    }

    /// What to do when its command is installed and signed out, for a person
    /// who may never have opened a terminal.
    pub fn signed_out(self) -> &'static str {
        match self {
            Agent::Claude => "Claude Code is installed, but signed out. Open Terminal, type claude auth login, press Return, and sign in.",
            Agent::Gemini => "Antigravity CLI is installed, but signed out. Open Terminal, type agy login, press Return, and sign in.",
            Agent::Codex => "Codex is installed, but signed out. Open Terminal, type codex login, press Return, and choose Sign in with ChatGPT.",
            _ => self.sign_in(),
        }
    }

    /// Environment variables associated with this provider's API billing.
    pub fn api_keys(self) -> &'static [&'static str] {
        match self {
            Agent::Claude => API_KEYS,
            Agent::Gemini => &["GEMINI_API_KEY", "GOOGLE_API_KEY", "GOOGLE_GENAI_USE_VERTEXAI", "GOOGLE_CLOUD_PROJECT", "AGY_ADC_AUTH"],
            Agent::OpenCode => &[],
            Agent::Codex => &["OPENAI_API_KEY", "CODEX_API_KEY"],
            Agent::Grok => &["XAI_API_KEY", "GROK_API_KEY"],
            Agent::Groq => &["GROQ_API_KEY"],
            Agent::OpenRouter => &["OPENROUTER_API_KEY"],
        }
    }

    /// Standard environment variables that hold a direct API key for this provider.
    pub fn key_env_vars(self) -> &'static [&'static str] {
        match self {
            Agent::Claude => &["ANTHROPIC_API_KEY"],
            Agent::Gemini => &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
            Agent::OpenCode => &[],
            Agent::Codex => &["OPENAI_API_KEY", "CODEX_API_KEY"],
            Agent::Grok => &["XAI_API_KEY", "GROK_API_KEY"],
            Agent::Groq => &["GROQ_API_KEY"],
            Agent::OpenRouter => &["OPENROUTER_API_KEY"],
        }
    }

    /// Curated selectable models for this provider.
    pub fn models(self, direct_api: bool) -> Vec<ModelSpec> {
        crate::keys::models_for(self, direct_api)
    }

    /// Default model for this provider and execution mode (`direct_api` vs CLI).
    pub fn default_model(self, direct_api: bool) -> &'static str {
        crate::keys::default_model(self, direct_api)
    }

    /// Resolves a model alias or saved per-provider model for this agent.
    pub fn resolve_model(self, asked: Option<&str>, direct_api: bool) -> String {
        crate::keys::resolve_model(self, asked, direct_api)
    }

    /// Default thinking level for this provider.
    pub fn default_thinking(self) -> Thinking {
        crate::keys::default_thinking(self)
    }

    /// Resolves the active thinking level for this provider.
    pub fn resolve_thinking(self, asked: Option<Thinking>) -> Thinking {
        crate::keys::resolve_thinking(self, asked)
    }

    /// The command, where its installers put it. An app started from the
    /// Dock has no shell PATH, so the usual install places are tried too.
    /// WALDO_CLAUDE, WALDO_AGY, or WALDO_CODEX names it outright.
    pub fn find(self) -> Option<PathBuf> {
        if !self.has_cli() {
            return None;
        }
        let named = match self {
            Agent::Claude => var_path("WALDO_CLAUDE").or_else(|| var_path("WALDO_BAR_CLAUDE")),
            Agent::Gemini => var_path("WALDO_AGY"),
            Agent::OpenCode => var_path("WALDO_OPENCODE"),
            Agent::Codex => var_path("WALDO_CODEX"),
            _ => None,
        };
        if named.is_some() {
            return named;
        }
        crate::discovery::find_binary(self.command())
    }

    /// True if its command is installed and, as far as Waldo knows, the
    /// person is signed in to it. The last look decides, so this is instant.
    pub fn login_ready(self) -> bool {
        self.find().is_some() && crate::discovery::harness_by_id(self.id(), false).is_none_or(|h| h.ready && h.signed_in != Some(false))
    }

    /// True if this platform is ready to run right now (via an API key or a signed-in CLI).
    pub fn is_ready(self) -> bool {
        api_key(self).is_some() || self.login_ready()
    }

    /// Short description of how this agent is ready (e.g. CLI path or masked API key).
    pub fn ready_source(self) -> Option<String> {
        if let Some(k) = api_key(self) {
            let src = key_source(self).unwrap_or_else(|| "API key".into());
            return Some(format!("{src} ({})", mask_key(&k)));
        }
        self.find().filter(|_| self.login_ready()).map(|p| p.display().to_string())
    }
}

/// How an AI could run, best first. With no pick made, a task runs on the
/// best one there is, and [`Agent::ALL`] settles a tie. A login the person
/// already has comes before anything that needs a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Standing {
    /// Installed and signed in.
    Login,
    /// Installed, and it did not say whether it is signed in.
    MaybeLogin,
    /// A key the person saved in Waldo.
    SavedKey,
    /// Installed, with no login Waldo can ask about: OpenCode.
    Installed,
    /// A key found in the environment.
    EnvKey,
}

impl Standing {
    fn of(agent: Agent, force_cli: bool, snap: Option<&crate::discovery::DiscoverySnapshot>) -> Option<Standing> {
        if !force_cli && stored_key(agent).is_some() {
            return Some(Standing::SavedKey);
        }
        let look = snap.and_then(|s| s.harnesses.iter().find(|h| h.id == agent.id()));
        let out = look.is_some_and(|h| !h.ready || h.signed_in == Some(false));
        if agent.find().is_some() && !out {
            return Some(match look.and_then(|h| h.signed_in) {
                _ if agent == Agent::OpenCode => Standing::Installed,
                Some(true) => Standing::Login,
                _ => Standing::MaybeLogin,
            });
        }
        (!force_cli && env_key(agent).is_some()).then_some(Standing::EnvKey)
    }
}

/// The AI a task runs on when the person has not picked one.
fn first_choice(standing: impl Fn(Agent) -> Option<Standing>) -> Option<Agent> {
    Agent::ALL.into_iter().filter_map(|a| standing(a).map(|s| (s, a))).min_by_key(|(s, _)| *s).map(|(_, a)| a)
}

/// Why no AI can run: the ones that are here and signed out, or that there
/// is none.
fn nothing_ready(snap: Option<&crate::discovery::DiscoverySnapshot>) -> String {
    let why: Vec<&str> = [Agent::Claude, Agent::Gemini]
        .iter()
        .filter_map(|a| snap?.harnesses.iter().find(|h| h.id == a.id() && !h.ready)?.status_error.as_deref())
        .collect();
    if why.is_empty() {
        NONE.to_string()
    } else {
        why.join(" ")
    }
}

fn var_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key).filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/".into())
}

/// The `claude` command. The bar runs Claude Code only.
pub fn find_claude() -> Option<PathBuf> {
    Agent::Claude.find()
}

/// The file that holds the agent the person picked: one word. Waldo's box
/// reads it while it is open, so it always names the AI the next task uses.
pub fn choice_file() -> PathBuf {
    crate::state::dir().join("agent")
}

/// The raw harness or provider ID stored in the choice file (`claude`, `gemini`,
/// `opencode`, or any custom discovered ACP harness ID).
pub fn chosen_id() -> Option<String> {
    std::fs::read_to_string(choice_file())
        .ok()
        .map(|t| t.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// The agent the person picked, with `waldo use` or in Waldo.app.
pub fn chosen() -> Option<Agent> {
    chosen_id().and_then(|t| Agent::parse(&t))
}

/// Keeps the person's pick (built-in agent ID or custom ACP harness ID).
pub fn choose_id(id: &str) -> std::io::Result<()> {
    let file = choice_file();
    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = file.with_extension("writing");
    std::fs::write(&tmp, format!("{}\n", id.trim()))?;
    std::fs::rename(tmp, file)
}

/// Keeps the person's pick for every task after this one.
pub fn choose(agent: Agent) -> std::io::Result<()> {
    choose_id(agent.id())
}

/// Full provider, model, and thinking catalog for the floating bar picker.
pub fn picker_catalog() -> Value {
    let force_cli = std::env::var_os("WALDO_FORCE_CLI").is_some_and(|v| !v.is_empty() && v != "0");
    let snap = crate::discovery::discover_fast();
    let mut list: Vec<Value> = Agent::ALL
        .iter()
        .copied()
        .map(|a| {
            let has_key = !force_cli && api_key(a).is_some();
            let direct_mode = has_key || !a.has_cli();
            let is_ready = has_key || a.login_ready();
            let model = a.resolve_model(None, direct_mode);
            let thinking = a.resolve_thinking(None);
            let brand = if has_key && a == Agent::Codex { "OpenAI" } else { a.brand() };
            let lookup_id = if has_key { format!("{}-api", a.id()) } else { a.id().to_string() };
            let disc = snap.harnesses.iter().find(|h| h.id.eq_ignore_ascii_case(&lookup_id));
            let discovered_models = discovered_models_from_snapshot(Some(&snap), a, direct_mode);
            let thinking_levels = thinking_levels_for(a, &model, direct_mode);
            let models: Vec<Value> = discovered_models
                .iter()
                .map(|m| {
                    json!({
                        "id": m.id,
                        "label": m.label,
                        "short": short_model_label(a, &m.id),
                        "note": m.note,
                        "thinkingLevels": m.thinking.ui_levels(),
                    })
                })
                .collect();
            json!({
                "id": a.id(),
                "brand": brand,
                "ready": is_ready,
                "hasKey": has_key,
                "hint": a.sign_in(),
                "interface": disc.map(|h| h.interface.as_str()).unwrap_or(if direct_mode { "direct_http" } else if a == Agent::OpenCode { "acp" } else { "cli_stream" }),
                "discoverySource": disc.map(|h| h.discovery_source.as_str()).unwrap_or("fallback"),
                "readyError": disc.and_then(|h| h.status_error.clone()),
                "model": model,
                "modelShort": short_model_label(a, &model),
                "thinking": thinking.id(),
                "thinkingLevels": thinking_levels,
                "models": models,
            })
        })
        .collect();

    for extra in crate::discovery::extra_runnable_acp_harnesses_in(&snap) {
        let model = chosen_model_for_id(&extra.id)
            .or_else(|| extra.current_model.clone())
            .or_else(|| extra.picker_models().first().map(|m| m.id.clone()))
            .unwrap_or_default();
        let thinking = chosen_thinking_for_id(&extra.id, Thinking::Off);
        let thinking_levels = extra
            .thinking_for_model(&model)
            .map(|c| c.ui_levels())
            .unwrap_or_default();
        let model_short = extra
            .find_model(&model)
            .map(|m| m.label.clone())
            .unwrap_or_else(|| model.clone());
        let models: Vec<Value> = extra
            .picker_models()
            .into_iter()
            .map(|m| {
                json!({
                    "id": m.id,
                    "label": m.label.clone(),
                    "short": m.label,
                    "note": m.note,
                    "thinkingLevels": m.thinking.ui_levels(),
                })
            })
            .collect();
        list.push(json!({
            "id": extra.id,
            "brand": extra.brand,
            "ready": extra.ready,
            "hasKey": false,
            "hint": "",
            "interface": extra.interface.as_str(),
            "discoverySource": extra.discovery_source,
            "readyError": extra.status_error,
            "model": model,
            "modelShort": model_short,
            "thinking": thinking.id(),
            "thinkingLevels": thinking_levels,
            "models": models,
        }));
    }
    Value::Array(list)
}

/// How a resolved agent or custom ACP harness will run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Backend {
    /// Direct in-process HTTP API loop against [`crate::exec::Executor`].
    DirectApi { key: String, model: String, thinking: Thinking },
    /// External CLI harness process (`claude`, `agy`, or `codex`).
    Cli { bin: PathBuf, model: Option<String>, thinking: Thinking },
    /// Agent Client Protocol (ACP) stdio harness (`opencode acp`, `agy acp`,
    /// `claude-agent-acp`, `codex-acp`, or any custom ACP server).
    Acp { spec: AcpSpec, model: Option<String>, thinking: Thinking },
}

/// A resolved target: either one of the built-in [`Agent`] providers or a
/// dynamically discovered ACP harness (`~/.waldo/harnesses.json` or `*-acp`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    BuiltIn(Agent),
    Acp(DiscoveredHarness),
}

impl Target {
    pub fn id(&self) -> &str {
        match self {
            Target::BuiltIn(a) => a.id(),
            Target::Acp(h) => &h.id,
        }
    }

    pub fn brand(&self) -> &str {
        match self {
            Target::BuiltIn(a) => a.brand(),
            Target::Acp(h) => &h.brand,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Target::BuiltIn(a) => a.name(),
            Target::Acp(h) => &h.name,
        }
    }

    pub fn active_name(&self) -> &str {
        match self {
            Target::BuiltIn(a) => a.active_name(),
            Target::Acp(h) => &h.name,
        }
    }

    pub fn plan(&self) -> &str {
        match self {
            Target::BuiltIn(a) => a.plan(),
            Target::Acp(h) => h.plan.as_deref().unwrap_or(&h.brand),
        }
    }

    pub fn active_plan(&self) -> String {
        match self {
            Target::BuiltIn(a) => a.active_plan(),
            Target::Acp(h) => {
                let model = chosen_model_for_id(&h.id)
                    .or_else(|| h.current_model.clone())
                    .or_else(|| h.picker_models().first().map(|m| m.id.clone()))
                    .unwrap_or_default();
                let label = h.find_model(&model).map(|m| m.label.clone()).unwrap_or(model.clone());
                let thinking = chosen_thinking_for_id(&h.id, Thinking::Off);
                let levels = h.thinking_for_model(&model).map(|c| c.ui_levels()).unwrap_or_default();
                if label.is_empty() {
                    h.brand.clone()
                } else if thinking == Thinking::Off || levels.is_empty() {
                    format!("{} · {label}", h.brand)
                } else {
                    format!("{} · {label} · {}", h.brand, thinking.label())
                }
            }
        }
    }

    pub fn as_agent(&self) -> Option<Agent> {
        match self {
            Target::BuiltIn(a) => Some(*a),
            Target::Acp(_) => None,
        }
    }
}

fn acp_workdir() -> PathBuf {
    let dir = crate::state::dir().join("work");
    let _ = std::fs::create_dir_all(&dir);
    if dir.is_dir() {
        dir
    } else {
        home()
    }
}

fn prefer_acp_exec() -> bool {
    std::env::var("WALDO_ACP")
        .ok()
        .map(|v| matches!(v.trim().to_lowercase().as_str(), "1" | "true" | "on" | "yes"))
        .unwrap_or(false)
}

/// Resolves which [`Agent`] and [`Backend`] a task should run on.
pub fn resolve_backend(
    asked: Option<Agent>,
    model_override: Option<&str>,
    thinking_override: Option<Thinking>,
) -> Result<(Agent, Backend), String> {
    let force_cli = std::env::var_os("WALDO_FORCE_CLI").is_some_and(|v| !v.is_empty() && v != "0");
    let use_acp = prefer_acp_exec();

    let backend_for = |agent: Agent| -> Option<Backend> {
        let thinking = agent.resolve_thinking(thinking_override);
        if agent == Agent::OpenCode {
            let bin = agent.find()?;
            let cwd = acp_workdir();
            let model = Some(agent.resolve_model(model_override, false));
            return Some(Backend::Acp {
                spec: AcpSpec {
                    bin,
                    args: vec!["acp".into(), "--cwd".into(), cwd.display().to_string()],
                    cwd,
                    drop_env: Vec::new(),
                    probe_model_capabilities: false,
                },
                model,
                thinking,
            });
        }
        if !force_cli {
            if let Some(key) = api_key(agent) {
                let model = agent.resolve_model(model_override, true);
                return Some(Backend::DirectApi { key, model, thinking });
            }
        }
        if use_acp {
            if agent == Agent::Gemini {
                if let Some(bin) = agent.find() {
                    let cwd = acp_workdir();
                    let model = Some(agent.resolve_model(model_override, false));
                    return Some(Backend::Acp {
                        spec: AcpSpec {
                            bin,
                            args: vec!["acp".into()],
                            cwd,
                            drop_env: agent.api_keys().iter().map(|s| (*s).to_string()).collect(),
                            probe_model_capabilities: false,
                        },
                        model,
                        thinking,
                    });
                }
            } else if matches!(agent, Agent::Claude | Agent::Codex) {
                if let Some(h) = crate::discovery::harness_by_id(agent.id(), false) {
                    if h.ready {
                        if let Some(mut spec) = h.acp_spec() {
                            spec.drop_env = agent.api_keys().iter().map(|s| (*s).to_string()).collect();
                            let model = Some(agent.resolve_model(model_override, false));
                            return Some(Backend::Acp { spec, model, thinking });
                        }
                    }
                }
            }
        }
        if let Some(bin) = agent.find() {
            let model = if model_override.is_some() || chosen_model_for(agent).is_some() || agent == Agent::Gemini {
                Some(agent.resolve_model(model_override, false))
            } else {
                None
            };
            return Some(Backend::Cli { bin, model, thinking });
        }
        None
    };

    if let Some(agent) = asked.or_else(chosen) {
        let on_login = force_cli || api_key(agent).is_none();
        if let Some(why) = agent.find().filter(|_| on_login).and_then(|bin| crate::discovery::login_problem(agent, &bin)) {
            return Err(format!("{why} {ELSE}"));
        }
        if let Some(b) = backend_for(agent) {
            return Ok((agent, b));
        }
        return Err(not_ready(agent));
    }

    let snap = crate::discovery::load_cached();
    first_choice(|a| Standing::of(a, force_cli, snap.as_ref()))
        .and_then(|a| Some((a, backend_for(a)?)))
        .ok_or_else(|| nothing_ready(snap.as_ref()))
}

/// Why the AI the person picked cannot run, and what to do. Waldo does not
/// move their task to another AI on his own.
pub fn not_ready(agent: Agent) -> String {
    if !agent.has_cli() {
        return format!("{} needs an API key. Get one at {}, then add it in Waldo's menu under Settings, Runs On, or with `waldo key {} <KEY>`. {ELSE}", agent.name(), agent.key_url(), agent.id());
    }
    if agent.find().is_some() {
        // What its own command said, which is most often that it is signed out.
        let why = crate::discovery::harness_by_id(agent.id(), false).and_then(|h| h.status_error);
        return format!("{} {ELSE}", why.as_deref().unwrap_or(agent.signed_out()));
    }
    format!("{} is not on this computer. Get it at {}, and sign in. {ELSE}", agent.name(), agent.install_url())
}

/// The last words of a run whose AI turned out to be signed out, for a
/// person: Claude Code says "Please run /login", which means nothing in
/// Waldo's box. None when the run ended for another reason.
pub fn login_lost(agent: Agent, said: &str) -> Option<&'static str> {
    let low = said.to_lowercase();
    let lost = match agent {
        Agent::Claude => low.contains("run /login"),
        Agent::Gemini => low.contains("not signed in") || low.contains("agy login"),
        _ => false,
    };
    lost.then(|| agent.signed_out())
}

/// Resolves either a built-in [`Agent`] or a dynamically discovered ACP harness
/// (from `~/.waldo/harnesses.json` or a `*-acp` binary on `PATH`).
pub fn resolve_target(
    asked: Option<&str>,
    model_override: Option<&str>,
    thinking_override: Option<Thinking>,
) -> Result<(Target, Backend), String> {
    let raw = asked.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).or_else(chosen_id);
    if let Some(id) = raw {
        if let Some(agent) = Agent::parse(&id) {
            let (a, b) = resolve_backend(Some(agent), model_override, thinking_override)?;
            return Ok((Target::BuiltIn(a), b));
        }
        if let Some(h) = crate::discovery::harness_by_id(&id, false).or_else(|| crate::discovery::harness_by_id(&id, true)) {
            if !h.ready {
                return Err(h
                    .status_error
                    .unwrap_or_else(|| format!("Harness {} is not ready. Run `waldo discover --refresh`.", h.name)));
            }
            if let Some(spec) = h.acp_spec() {
                let model = model_override
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| chosen_model_for_id(&h.id))
                    .or_else(|| h.current_model.clone())
                    .or_else(|| h.picker_models().first().map(|m| m.id.clone()));
                let thinking = thinking_override.unwrap_or_else(|| chosen_thinking_for_id(&h.id, Thinking::Off));
                return Ok((Target::Acp(h), Backend::Acp { spec, model, thinking }));
            }
            return Err(format!(
                "Harness {} uses interface `{}` and does not support ACP execution yet.",
                h.name,
                h.interface.as_str()
            ));
        }
        return Err(format!(
            "Waldo does not know an AI or ACP harness named {id}. Pick claude, gemini, opencode, codex, grok, groq, openrouter, or run `waldo discover`."
        ));
    }

    match resolve_backend(None, model_override, thinking_override) {
        Ok((a, b)) => Ok((Target::BuiltIn(a), b)),
        Err(err) => {
            if let Some(h) = crate::discovery::extra_runnable_acp_harnesses(true).into_iter().next() {
                if let Some(spec) = h.acp_spec() {
                    let model = model_override
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .or_else(|| chosen_model_for_id(&h.id))
                        .or_else(|| h.current_model.clone())
                        .or_else(|| h.picker_models().first().map(|m| m.id.clone()));
                    let thinking = thinking_override.unwrap_or_else(|| chosen_thinking_for_id(&h.id, Thinking::Off));
                    return Ok((Target::Acp(h), Backend::Acp { spec, model, thinking }));
                }
            }
            Err(err)
        }
    }
}

/// The agent a task runs on, and its source (CLI path or API key label):
/// the one asked for, else the one picked, else the first one ready.
pub fn resolve(asked: Option<Agent>) -> Result<(Agent, PathBuf), String> {
    let (agent, backend) = resolve_backend(asked, None, None)?;
    match backend {
        Backend::Cli { bin, .. } => Ok((agent, bin)),
        Backend::Acp { spec, .. } => Ok((agent, spec.bin)),
        Backend::DirectApi { model, thinking, .. } => {
            Ok((agent, PathBuf::from(format!("API key ({model}, thinking: {})", thinking.id()))))
        }
    }
}

/// What a run says, one event at a time.
#[derive(Clone, Debug, PartialEq)]
pub enum Ev {
    /// The id to pass to the next run, so it carries on the same session.
    Session(String),
    /// The agent's own words.
    Say(String),
    /// A tool call, as one short line.
    Tool(String),
    /// A tool said no or failed, in words for a person.
    ToolError(String),
    /// An agreed job is over: its checks, with proof. See [`crate::job`].
    Report(Value),
    /// The run is over. `answer` is the agent's last reply.
    Done { ok: bool, note: String, answer: String },
}

pub fn cut(s: &str, max: usize) -> String {
    let flat: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        format!("{}…", flat.chars().take(max).collect::<String>())
    }
}

/// One short line for a tool call, such as `click "Equals" in Calculator`.
pub fn tool_line(name: &str, input: &Value) -> String {
    let s = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("");
    let in_app = if s("app").is_empty() { String::new() } else { format!(" in {}", s("app")) };
    let target = || -> String {
        if let Some(labels) = input.get("labels").and_then(Value::as_array) {
            let list: Vec<String> = labels.iter().filter_map(Value::as_str).map(|l| format!("\"{l}\"")).collect();
            list.join(", ")
        } else if let Some(ids) = input.get("ids").and_then(Value::as_array) {
            let list: Vec<String> = ids.iter().map(Value::to_string).collect();
            format!("elements {}", list.join(", "))
        } else if !s("label").is_empty() {
            format!("\"{}\"", s("label"))
        } else if let Some(id) = input.get("id") {
            format!("element {id}")
        } else if let (Some(x), Some(y)) = (input.get("x"), input.get("y")) {
            format!("at {x},{y}")
        } else {
            String::new()
        }
    };
    if let Some(verb) = name.strip_prefix("mcp__waldo__") {
        let detail = match verb {
            "see" => {
                let what = if s("app").is_empty() { "the front app" } else { s("app") };
                if s("filter").is_empty() {
                    what.to_string()
                } else {
                    format!("{what}, filter \"{}\"", s("filter"))
                }
            }
            "click" | "scroll" => format!("{}{in_app}", target()),
            "type" => {
                let chars = s("text").chars().count();
                let into = target();
                let into = if into.is_empty() { String::new() } else { format!(" into {into}") };
                format!("{chars} characters{into}{in_app}")
            }
            "key" => match input.get("keys") {
                Some(Value::String(k)) => format!("{k}{in_app}"),
                Some(Value::Array(ks)) => {
                    let list: Vec<&str> = ks.iter().filter_map(Value::as_str).collect();
                    format!("{}{in_app}", list.join(", "))
                }
                _ => String::new(),
            },
            "app" => format!("{} {}", s("action"), if s("name").is_empty() { s("target") } else { s("name") }),
            "wait" => {
                let what = if !s("label").is_empty() {
                    format!("\"{}\"{in_app}", s("label"))
                } else if !s("url").is_empty() {
                    format!("url \"{}\"{in_app}", s("url"))
                } else if !s("window").is_empty() {
                    format!("window \"{}\"{in_app}", s("window"))
                } else if !s("app").is_empty() {
                    s("app").to_string()
                } else {
                    "change".to_string()
                };
                format!("for {what}")
            }
            "run" => {
                let count = input.get("steps").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
                format!("{count} steps{in_app}")
            }
            "confirm" => format!("{}: {}", s("gate"), cut(s("summary"), 80)),
            _ => cut(&input.to_string(), 80),
        };
        return format!("{verb} {}", detail.trim()).trim().to_string();
    }
    match name {
        "Bash" => format!("$ {}", cut(s("command"), 100)),
        "Read" | "Edit" | "Write" => {
            let path = s("file_path");
            format!("{} {}", name.to_lowercase(), path.rsplit('/').next().unwrap_or(path))
        }
        _ => format!("{name} {}", cut(&input.to_string(), 70)).trim().to_string(),
    }
}

fn result_text(item: &Value) -> String {
    match item.get("content") {
        Some(Value::String(t)) => t.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    }
}

/// A refusal from the tools ends with orders for the model. The person
/// needs only the first part, and it is about them.
pub fn for_a_person(text: &str) -> String {
    let short = text.split(" Do not retry").next().unwrap_or(text);
    match short.strip_prefix("The user ") {
        // "You" is the AI in the first, and the person in the second.
        Some(rest) => format!("You {}", rest.replacen("paused you", "paused Waldo", 1)),
        None => short.to_string(),
    }
}

/// Turns one line of Claude Code's `--output-format stream-json` into events.
pub fn parse_line(line: &str) -> Vec<Ev> {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return Vec::new() };
    let mut out = Vec::new();
    let content = || v["message"]["content"].as_array().cloned().unwrap_or_default();
    match v["type"].as_str().unwrap_or("") {
        "system" if v["subtype"] == "init" => {
            if let Some(id) = v["session_id"].as_str() {
                out.push(Ev::Session(id.to_string()));
            }
        }
        // Claude Code tries again for up to three minutes. The first two tries
        // pass in a moment. From the third on, the person hears of it.
        "system" if v["subtype"] == "api_retry" => {
            let (n, of) = (v["attempt"].as_u64().unwrap_or(0), v["max_retries"].as_u64().unwrap_or(0));
            if n >= 3 {
                let what = match v["error_status"].as_u64() {
                    None => "Claude Code cannot reach Anthropic. Check your internet connection.".to_string(),
                    Some(429 | 500..) => "Anthropic is busy.".to_string(),
                    Some(code) => format!("Anthropic answered with error {code}."),
                };
                out.push(Ev::Say(format!("{what} Trying again, {n} of {of}.")));
            }
        }
        "assistant" => {
            for item in content() {
                match item["type"].as_str().unwrap_or("") {
                    "text" => {
                        let t = item["text"].as_str().unwrap_or("").trim();
                        if !t.is_empty() {
                            out.push(Ev::Say(t.to_string()));
                        }
                    }
                    // ToolSearch is Claude Code loading a tool. It is not a step.
                    "tool_use" if item["name"] == "ToolSearch" => {}
                    "tool_use" => out.push(Ev::Tool(tool_line(
                        item["name"].as_str().unwrap_or("tool"),
                        &item["input"],
                    ))),
                    _ => {}
                }
            }
        }
        "user" => {
            for item in content() {
                if item["type"] == "tool_result" && item["is_error"] == true {
                    out.push(Ev::ToolError(cut(&for_a_person(&result_text(&item)), 220)));
                }
            }
        }
        "result" => {
            let ok = v["is_error"] != true && v["subtype"] == "success";
            let secs = v["duration_ms"].as_f64().unwrap_or(0.0) / 1000.0;
            let turns = v["num_turns"].as_u64().unwrap_or(0);
            let answer = v["result"].as_str().unwrap_or("").trim().to_string();
            let note = if ok {
                format!("Done in {secs:.0} seconds, {turns} turns.")
            } else {
                let why = v["result"].as_str().or(v["subtype"].as_str()).unwrap_or("it failed");
                format!("The run ended early: {}", cut(why, 200))
            };
            if let Some(id) = v["session_id"].as_str() {
                out.push(Ev::Session(id.to_string()));
            }
            out.push(Ev::Done { ok, note, answer });
        }
        _ => {}
    }
    out
}

pub(crate) fn done_note(secs: f64, steps: u32) -> String {
    let steps = if steps == 1 { "1 step".to_string() } else { format!("{steps} steps") };
    let whole = secs.round() as u64;
    if whole < 120 {
        format!("Done in {whole} seconds, {steps}.")
    } else {
        format!("Done in {} min {} s, {steps}.", whole / 60, whole % 60)
    }
}

/// Antigravity CLI reads a tool's schema from a file before it calls the
/// tool, and keeps the screenshot a tool returns in a file it then opens.
/// Neither is a step of its own.
fn plumbing(name: &str, params: &Value) -> bool {
    let path = params["Path"].as_str().or_else(|| params["DirectoryPath"].as_str()).unwrap_or("");
    let file = path.rsplit('/').next().unwrap_or("");
    matches!(name, "read_file" | "view_file" | "list_dir")
        && (path.contains("/antigravity-cli/mcp/") || (path.contains("/.system_generated/steps/") && file.starts_with("media_")))
}

/// One short line for an Antigravity CLI tool call. Waldo's tools arrive
/// through its one tool for MCP servers.
fn agy_tool_line(name: &str, params: &Value) -> String {
    if name == "call_mcp_tool" {
        let server = params["ServerName"].as_str().unwrap_or("");
        let tool = params["ToolName"].as_str().unwrap_or("tool");
        return tool_line(&format!("mcp__{server}__{tool}"), &params["Arguments"]);
    }
    let path = params["Path"].as_str().or_else(|| params["AbsolutePath"].as_str()).or_else(|| params["DirectoryPath"].as_str());
    if let Some(c) = params["CommandLine"].as_str().or_else(|| params["Command"].as_str()) {
        format!("$ {}", cut(c, 100))
    } else if let Some(p) = path {
        format!("{} {}", name.replace('_', " "), p.rsplit('/').next().unwrap_or(p))
    } else {
        tool_line(name, params)
    }
}

/// Reads one run's output, line by line, into events. Claude Code and Codex
/// send each message whole. Antigravity CLI sends its words in pieces, and
/// this puts them back together.
pub struct Reader {
    agent: Agent,
    /// Words of the message being written.
    words: String,
    /// The step those words belong to.
    step: Option<u64>,
    /// The agent's last message: the answer if the run ends without one.
    last: String,
    /// Tool steps already told, so none is told twice.
    told: HashSet<u64>,
    /// Tool calls so far.
    steps: u32,
    /// The last error the run reported, for a run that ends without saying so.
    error: Option<String>,
    started: Instant,
    done: bool,
}

impl Reader {
    pub fn new(agent: Agent) -> Reader {
        Reader {
            agent,
            words: String::new(),
            step: None,
            last: String::new(),
            told: HashSet::new(),
            steps: 0,
            error: None,
            started: Instant::now(),
            done: false,
        }
    }

    /// One line of the run's output.
    pub fn line(&mut self, line: &str) -> Vec<Ev> {
        let out = match self.agent {
            Agent::Claude => parse_line(line),
            Agent::Gemini => self.agy(line),
            Agent::OpenCode | Agent::Codex | Agent::Grok | Agent::Groq | Agent::OpenRouter => self.codex(line),
        };
        for ev in &out {
            match ev {
                Ev::Say(t) => self.last = t.clone(),
                Ev::Done { .. } => self.done = true,
                _ => {}
            }
        }
        out
    }

    /// True once the run has said it is over.
    pub fn done(&self) -> bool {
        self.done
    }

    /// After the last line: any words still held, and, for a run that ended
    /// without saying so, the last error it reported.
    pub fn end(&mut self) -> Vec<Ev> {
        let mut out = Vec::new();
        self.flush(&mut out);
        if !self.done {
            if let Some(why) = self.error.take() {
                self.done = true;
                out.push(Ev::Done { ok: false, note: format!("The run ended early: {}", cut(&why, 200)), answer: self.last.clone() });
            }
        }
        out
    }

    fn flush(&mut self, out: &mut Vec<Ev>) {
        let t = self.words.trim().to_string();
        self.words.clear();
        if !t.is_empty() {
            self.last = t.clone();
            out.push(Ev::Say(t));
        }
    }

    /// Antigravity CLI's `--output-format stream-json`.
    fn agy(&mut self, line: &str) -> Vec<Ev> {
        let Ok(v) = serde_json::from_str::<Value>(line) else { return Vec::new() };
        let mut out = Vec::new();
        match v["event"].as_str().unwrap_or("") {
            "init" => {
                if let Some(id) = v["conversation_id"].as_str().filter(|id| !id.is_empty()) {
                    out.push(Ev::Session(id.to_string()));
                }
            }
            "step_update" => {
                let s = &v["step_update"];
                let step = s["step_index"].as_u64();
                let state = s["state"].as_str().unwrap_or("");
                match s["step_type"].as_str().unwrap_or("") {
                    "agent_response" => {
                        if self.step != step {
                            self.flush(&mut out);
                            self.step = step;
                        }
                        if let Some(t) = s["text_delta"].as_str() {
                            self.words.push_str(t);
                        }
                        if state != "ACTIVE" {
                            self.flush(&mut out);
                        }
                    }
                    "tool" => {
                        self.flush(&mut out);
                        let info = &s["tool_info"];
                        let name = info["name"].as_str().or_else(|| s["tool_name"].as_str()).unwrap_or("tool");
                        let params = &info["parameters"];
                        if plumbing(name, params) {
                            return out;
                        }
                        if let Some(i) = step {
                            if self.told.insert(i) {
                                self.steps += 1;
                                out.push(Ev::Tool(agy_tool_line(name, params)));
                            }
                        }
                        if state == "ERROR" {
                            let why = info["error"]["message"].as_str().unwrap_or("The tool failed.");
                            let first = why.lines().next().unwrap_or(why);
                            out.push(Ev::ToolError(cut(&for_a_person(first), 220)));
                        }
                    }
                    _ => {}
                }
            }
            "result" => {
                self.flush(&mut out);
                let r = &v["result"];
                let status = r["status"].as_str().unwrap_or("");
                let refused: Vec<&str> = r["denied_actions"]
                    .as_array()
                    .map(|list| list.iter().filter_map(|d| d["action"].as_str()).collect())
                    .unwrap_or_default();
                // Its tools were refused and it said nothing: a success in name only.
                let barred = !refused.is_empty() && r["response"].as_str().is_none_or(|t| t.trim().is_empty());
                let ok = status == "SUCCESS" && !barred;
                let answer = r["response"]
                    .as_str()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| self.last.clone());
                let secs = r["duration_seconds"].as_f64().unwrap_or_else(|| self.started.elapsed().as_secs_f64());
                let mut note = if ok {
                    done_note(secs, self.steps)
                } else if status == "SUCCESS" {
                    "The task is not finished.".to_string()
                } else {
                    let why = r["error"]
                        .as_str()
                        .or_else(|| r["error"]["message"].as_str())
                        .unwrap_or(if status.is_empty() { "it failed" } else { status });
                    format!("The run ended early: {}", cut(why, 200))
                };
                if !refused.is_empty() {
                    note.push_str(&format!(" Antigravity CLI refused: {}.", refused.join(", ")));
                }
                // A run that never began has an empty id, which is no thread to carry on.
                if let Some(id) = r["conversation_id"].as_str().filter(|id| !id.is_empty()) {
                    out.push(Ev::Session(id.to_string()));
                }
                out.push(Ev::Done { ok, note, answer });
            }
            _ => {}
        }
        out
    }

    /// Codex's `exec --json`.
    fn codex(&mut self, line: &str) -> Vec<Ev> {
        let Ok(v) = serde_json::from_str::<Value>(line) else { return Vec::new() };
        let mut out = Vec::new();
        let item = &v["item"];
        match v["type"].as_str().unwrap_or("") {
            "thread.started" => {
                if let Some(id) = v["thread_id"].as_str() {
                    out.push(Ev::Session(id.to_string()));
                }
            }
            "item.started" => match item["type"].as_str().unwrap_or("") {
                "mcp_tool_call" => {
                    self.steps += 1;
                    let server = item["server"].as_str().unwrap_or("");
                    let tool = item["tool"].as_str().unwrap_or("tool");
                    out.push(Ev::Tool(tool_line(&format!("mcp__{server}__{tool}"), &item["arguments"])));
                }
                "command_execution" => {
                    self.steps += 1;
                    out.push(Ev::Tool(tool_line("Bash", &json!({ "command": item["command"] }))));
                }
                "web_search" => {
                    self.steps += 1;
                    out.push(Ev::Tool(format!("search {}", cut(item["query"].as_str().unwrap_or(""), 80)).trim().to_string()));
                }
                _ => {}
            },
            "item.completed" => match item["type"].as_str().unwrap_or("") {
                "agent_message" => {
                    let t = item["text"].as_str().unwrap_or("").trim();
                    if !t.is_empty() {
                        out.push(Ev::Say(t.to_string()));
                    }
                }
                // A tool that said no comes back failed, with its words as the result.
                "mcp_tool_call" if item["status"] == "failed" || item["error"].is_object() => {
                    let why = item["error"]["message"]
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| result_text(&item["result"]));
                    let why = if why.trim().is_empty() { "The tool failed.".to_string() } else { why };
                    out.push(Ev::ToolError(cut(&for_a_person(&why), 220)));
                }
                "error" => self.error = item["message"].as_str().map(str::to_string),
                _ => {}
            },
            "turn.completed" => out.push(Ev::Done {
                ok: true,
                note: done_note(self.started.elapsed().as_secs_f64(), self.steps),
                answer: self.last.clone(),
            }),
            "turn.failed" => {
                let why = v["error"]["message"].as_str().unwrap_or("it failed");
                out.push(Ev::Done { ok: false, note: format!("The run ended early: {}", cut(why, 200)), answer: self.last.clone() });
            }
            "error" => self.error = v["message"].as_str().map(str::to_string),
            _ => {}
        }
        out
    }
}

/// Waldo as a run's only MCP server.
pub struct Server<'a> {
    /// This waldo.
    pub waldo: &'a Path,
    /// Environment for it, such as where to put what the agent says.
    pub env: &'a [(String, String)],
}

/// The MCP config that gives a Claude Code run exactly one server: this Waldo.
pub fn mcp_config(waldo: &Path, env: &[(String, String)]) -> String {
    let env: serde_json::Map<String, Value> = env.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
    json!({ "mcpServers": { "waldo": { "command": waldo, "args": ["mcp"], "env": env } } }).to_string()
}

/// What an agent with no flag for its system prompt is told up front: who
/// started it, where Waldo's tools are, and Waldo's rules.
pub fn instructions() -> String {
    format!("{PROMPT}\n\n{SERVER}\n\n{}\n", crate::tools::instructions())
}

/// Instructions sent on the first turn of an ACP session (works across
/// `opencode acp`, `agy acp`, `claude-agent-acp`, `codex-acp`, and custom ACP servers).
pub fn acp_instructions() -> String {
    format!(
        "{PROMPT}\n\nWaldo's tools are provided by the MCP server named waldo: \
see, click, type, key, scroll, drag, app, wait, run, and confirm. Strictly use only \
these Waldo tools to see and drive the Mac.\n\n{}\n",
        crate::tools::instructions()
    )
}

/// A TOML string, for Codex's `-c` settings. A JSON string is one.
fn toml_string(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// Waldo as Codex's MCP server, as one TOML inline table. Its tools need
/// no approval, a paused tool call has fifteen minutes, and the run fails
/// if Waldo does not start. Codex hands an MCP server only the environment
/// it is given here.
fn codex_server(server: &Server) -> String {
    let env: Vec<String> = server.env.iter().map(|(k, v)| format!("{}={}", toml_string(k), toml_string(v))).collect();
    format!(
        "{{command={},args=[\"mcp\"],env={{{}}},required=true,tool_timeout_sec=900.0,default_tools_approval_mode=\"approve\"}}",
        toml_string(&server.waldo.to_string_lossy()),
        env.join(",")
    )
}

/// Antigravity CLI's MCP config for its run folder: Waldo, and nothing else
/// the folder adds. A paused tool call has fifteen minutes. Waldo's
/// environment comes from the run's own.
pub fn agy_mcp_config(waldo: &Path) -> String {
    let v = json!({ "mcpServers": { "waldo": { "command": waldo, "args": ["mcp"], "timeoutSeconds": 900 } } });
    format!("{}\n", serde_json::to_string_pretty(&v).unwrap_or_default())
}

/// Allows Waldo's tools in Antigravity CLI's settings, and keeps the rest
/// as it was. A headless run cannot ask the person, so it refuses any tool
/// its settings do not allow. Returns the new text, or None when the rule
/// is there already. Refuses settings that bill a Gemini API key.
pub fn agy_settings(text: &str) -> Result<Option<String>, String> {
    let mut v: Value = if text.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(text).map_err(|e| {
            format!("Antigravity CLI's settings.json is not plain JSON ({e}). Add \"{AGY_RULE}\" to permissions.allow in it.")
        })?
    };
    if v.get("modelProvider").and_then(Value::as_str) == Some("gemini") {
        return Err("Antigravity CLI is set to bill a Gemini API key: modelProvider is gemini in \
~/.gemini/antigravity-cli/settings.json. Waldo runs on your Google AI plan. Remove modelProvider, then ask again."
            .into());
    }
    let denied = v["permissions"]["deny"]
        .as_array()
        .is_some_and(|list| list.iter().any(|r| r == AGY_RULE || r == "mcp(*)" || r.as_str().is_some_and(|r| r.starts_with("mcp(waldo/"))));
    if denied {
        return Err("Antigravity CLI's settings deny Waldo's tools. Take the waldo rule out of permissions.deny in \
~/.gemini/antigravity-cli/settings.json, or pick another AI with waldo use."
            .into());
    }
    let not_object = "Antigravity CLI's settings.json is not laid out as Waldo expects. Add \"mcp(waldo/*)\" to permissions.allow in it.";
    let root = v.as_object_mut().ok_or(not_object)?;
    let perms = root.entry("permissions").or_insert_with(|| json!({})).as_object_mut().ok_or(not_object)?;
    let allow = perms.entry("allow").or_insert_with(|| json!([])).as_array_mut().ok_or(not_object)?;
    if allow.iter().any(|r| r == AGY_RULE || r == "mcp(*)") {
        return Ok(None);
    }
    allow.push(json!(AGY_RULE));
    let pretty = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    Ok(Some(format!("{pretty}\n")))
}

/// What `codex login status` printed, read for the plan: a run goes ahead
/// only when Codex is signed in with ChatGPT.
pub fn codex_signed_in(status: &str) -> Result<(), String> {
    if status.contains("Logged in using ChatGPT") {
        Ok(())
    } else if status.contains("API key") {
        Err("Codex is signed in with an API key, which bills per use. Waldo runs on your ChatGPT plan: \
run codex logout, then codex login, and choose Sign in with ChatGPT."
            .into())
    } else if status.contains("Not logged in") {
        Err("Codex is not signed in. Run codex login and choose Sign in with ChatGPT.".into())
    } else {
        let said = cut(status, 120);
        Err(format!("Codex is not signed in with ChatGPT{}. Run codex login and choose Sign in with ChatGPT.", if said.is_empty() { String::new() } else { format!(" ({said})") }))
    }
}

fn write_if_changed(path: &Path, text: &str) -> Result<(), String> {
    if std::fs::read_to_string(path).ok().as_deref() == Some(text) {
        return Ok(());
    }
    write_whole(path, text)
}

/// Another app's settings file as text, or empty when there is none. A file
/// that is there and cannot be read is an error, so it is never written over.
pub fn read_settings(path: &Path) -> Result<String, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("Could not read {}: {e}", path.display())),
    }
}

/// Writes a file in one rename. It keeps who may read the file, and writes
/// through a link rather than replace it. A new file is for this person only:
/// settings like these can hold tokens.
pub fn write_whole(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let real = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let mode = std::fs::metadata(&real).map(|m| m.permissions().mode() & 0o777).unwrap_or(0o600);
    let tmp = real.with_extension("waldo-writing");
    let _ = std::fs::remove_file(&tmp);
    let wrote = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .and_then(|()| std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode)))
        .and_then(|()| std::fs::rename(&tmp, &real));
    wrote.map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("Could not write {}: {e}", real.display())
    })
}

/// Readies a run of `agent`, whose command is `bin`, and returns the folder
/// the run starts in. Antigravity CLI reads its MCP servers and its standing
/// instructions from the folder it starts in, so it gets a folder of
/// Waldo's own, and its settings must allow Waldo's tools. Codex must be
/// signed in with ChatGPT, not an API key.
#[allow(clippy::disallowed_methods)] // asks codex how it is signed in: no typed API for that
pub fn prepare(agent: Agent, bin: &Path, server: &Server) -> Result<PathBuf, String> {
    match agent {
        Agent::Claude | Agent::Grok | Agent::Groq | Agent::OpenRouter => Ok(home()),
        Agent::OpenCode => Ok(acp_workdir()),
        Agent::Codex => {
            if api_key(Agent::Codex).is_some() {
                return Ok(home());
            }
            let mut cmd = Command::new(bin);
            cmd.args(["login", "status"]).stdin(std::process::Stdio::null());
            crate::env::sanitize_command(&mut cmd);
            let out = cmd
                .output()
                .map_err(|e| format!("Could not ask Codex how it is signed in: {e}"))?;
            let said = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            codex_signed_in(&said)?;
            Ok(home())
        }
        Agent::Gemini => {
            let dir = crate::state::dir().join("agy");
            let config = dir.join(".agents");
            std::fs::create_dir_all(&config).map_err(|e| format!("Could not make {}: {e}", config.display()))?;
            write_if_changed(&config.join("mcp_config.json"), &agy_mcp_config(server.waldo))?;
            write_if_changed(&dir.join("AGENTS.md"), &instructions())?;
            let settings = home().join(".gemini/antigravity-cli/settings.json");
            let text = read_settings(&settings)?;
            if let Some(new) = agy_settings(&text)? {
                if let Some(parent) = settings.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| format!("Could not make {}: {e}", parent.display()))?;
                }
                write_if_changed(&settings, &new)?;
            }
            Ok(dir)
        }
    }
}

/// One task for one run.
pub struct Task<'a> {
    pub text: &'a str,
    /// Carry on this earlier session.
    pub resume: Option<&'a str>,
    pub model: Option<&'a str>,
}

/// The command for one headless run of `agent`, whose command is `bin`,
/// with Waldo's tools, on the person's own plan. It drops every API key
/// from the environment. Waldo is the run's only MCP server, and Waldo's
/// tools need no prompt. The hard stops still ask the person. `dir` is the
/// folder from [`prepare`].
pub fn command(agent: Agent, bin: &Path, task: &Task, server: &Server, dir: &Path) -> Command {
    command_with_thinking(agent, bin, task, None, server, dir)
}

/// Like [`command`], with an optional per-provider [`Thinking`] effort level.
#[allow(clippy::disallowed_methods)] // the agent is a separate process by design
pub fn command_with_thinking(
    agent: Agent,
    bin: &Path,
    task: &Task,
    thinking: Option<Thinking>,
    server: &Server,
    dir: &Path,
) -> Command {
    let mut cmd = Command::new(bin);
    crate::env::sanitize_command(&mut cmd);
    match agent {
        Agent::Claude => {
            cmd.arg("-p").arg(task.text);
            cmd.args(["--output-format", "stream-json", "--verbose"]);
            cmd.arg("--mcp-config").arg(mcp_config(server.waldo, server.env)).arg("--strict-mcp-config");
            cmd.args(["--allowedTools", "mcp__waldo"]);
            cmd.args(["--disallowedTools", "Bash"]);
            cmd.args(["--append-system-prompt", PROMPT]);
            if let Some(id) = task.resume {
                cmd.args(["--resume", id]);
            }
            if let Some(model) = task.model {
                cmd.args(["--model", model]);
            }
            if let Some(t) = thinking.filter(|t| *t != Thinking::Off) {
                let eff_model = task
                    .model
                    .map(str::to_string)
                    .or_else(|| chosen_model_for(Agent::Claude))
                    .unwrap_or_else(|| dynamic_default_model(Agent::Claude, false));
                let cap = thinking_capability_for(Agent::Claude, &eff_model, false);
                if let Some(effort) = cap.resolve_effort(t).filter(|e| e != "off") {
                    cmd.args(["--effort", &effort]);
                }
            }
        }
        Agent::Gemini => {
            // Waldo as its MCP server, and what it is told up front, are in
            // `dir`. It hands its own environment on to Waldo.
            let model = task.model.unwrap_or(AGY_MODEL);
            let cap = thinking_capability_for(Agent::Gemini, model, false);
            let requested = thinking.unwrap_or(Thinking::Low);
            cmd.arg("-p").arg(task.text);
            cmd.args(["--output-format", "stream-json", "--disable-slash-commands"]);
            if let Some(effort) = cap.resolve_effort(requested).filter(|e| e != "off") {
                cmd.args(["--effort", &effort]);
            }
            if let Some(id) = task.resume {
                cmd.args(["--conversation", id]);
            }
            cmd.args(["--model", model]);
            for (k, v) in server.env {
                cmd.env(k, v);
            }
        }
        Agent::OpenCode => {
            cmd.args(["acp", "--cwd"]).arg(dir);
        }
        Agent::Codex | Agent::Grok | Agent::Groq | Agent::OpenRouter => {
            cmd.args(["exec", "--json", "--skip-git-repo-check"]);
            // Waldo replaces every MCP server the person set up, for this run only.
            cmd.arg("-c").arg(format!("mcp_servers={{waldo={}}}", codex_server(server)));
            cmd.arg("-c").arg(format!("developer_instructions={}", toml_string(&instructions())));
            if let Some(t) = thinking.filter(|t| *t != Thinking::Off && *t != Thinking::Low) {
                let effort = match t {
                    Thinking::XHigh => "high",
                    other => other.cli_effort(),
                };
                cmd.arg("-c").arg(format!("model_reasoning_effort={}", toml_string(effort)));
            }
            if let Some(model) = task.model {
                cmd.args(["--model", model]);
            }
            if let Some(id) = task.resume {
                cmd.args(["resume", id]);
            }
            cmd.arg("--").arg(task.text);
        }
    }
    cmd.current_dir(dir);
    for key in agent.api_keys() {
        cmd.env_remove(key);
    }
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn waldo_tools_read_as_plain_actions() {
        assert_eq!(tool_line("mcp__waldo__click", &json!({"label":"Equals","app":"Calculator"})), "click \"Equals\" in Calculator");
        assert_eq!(tool_line("mcp__waldo__click", &json!({"id":4})), "click element 4");
        assert_eq!(tool_line("mcp__waldo__click", &json!({"x":10,"y":20})), "click at 10,20");
        assert_eq!(tool_line("mcp__waldo__see", &json!({})), "see the front app");
        assert_eq!(tool_line("mcp__waldo__see", &json!({"app":"Mail","filter":"send"})), "see Mail, filter \"send\"");
        assert_eq!(tool_line("mcp__waldo__key", &json!({"keys":["cmd+a","delete"]})), "key cmd+a, delete");
        assert_eq!(tool_line("mcp__waldo__app", &json!({"action":"open","name":"Notes"})), "app open Notes");
    }

    #[test]
    fn typed_text_is_counted_not_shown() {
        let line = tool_line("mcp__waldo__type", &json!({"text":"hunter2","label":"Password"}));
        assert_eq!(line, "type 7 characters into \"Password\"");
        assert!(!line.contains("hunter2"));
    }

    #[test]
    fn other_tools_stay_short() {
        assert_eq!(tool_line("Bash", &json!({"command":"ls  -la\n/tmp"})), "$ ls -la /tmp");
        assert_eq!(tool_line("Read", &json!({"file_path":"/a/b/c.rs"})), "read c.rs");
        assert!(tool_line("Bash", &json!({"command":"x".repeat(500)})).chars().count() < 110);
    }

    #[test]
    fn a_stream_parses_into_events() {
        let init = r#"{"type":"system","subtype":"init","session_id":"abc"}"#;
        assert_eq!(parse_line(init), vec![Ev::Session("abc".into())]);

        let turn = r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"hm"},{"type":"text","text":" On it. "},{"type":"tool_use","name":"mcp__waldo__see","input":{"app":"Calculator"}}]}}"#;
        assert_eq!(parse_line(turn), vec![Ev::Say("On it.".into()), Ev::Tool("see Calculator".into())]);

        let bad = r#"{"type":"user","message":{"content":[{"type":"tool_result","is_error":true,"content":[{"type":"text","text":"The user said no. Nothing was done. Do not retry it and do not reach the same result another way."}]}]}}"#;
        assert_eq!(parse_line(bad), vec![Ev::ToolError("You said no. Nothing was done.".into())]);

        let plumbing = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"ToolSearch","input":{"query":"select:mcp__waldo__click"}}]}}"#;
        assert!(parse_line(plumbing).is_empty());

        let good = r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"ok"}]}}"#;
        assert!(parse_line(good).is_empty());

        let end = r#"{"type":"result","subtype":"success","is_error":false,"result":"5535","session_id":"abc","num_turns":12,"duration_ms":10785}"#;
        assert_eq!(
            parse_line(end),
            vec![Ev::Session("abc".into()), Ev::Done { ok: true, note: "Done in 11 seconds, 12 turns.".into(), answer: "5535".into() }]
        );

        let fail = r#"{"type":"result","subtype":"error_max_turns","is_error":true,"session_id":"abc"}"#;
        assert!(matches!(&parse_line(fail)[1], Ev::Done { ok: false, note, .. } if note.contains("error_max_turns")));

        assert!(parse_line("not json").is_empty());
    }

    #[test]
    fn a_pause_reads_as_the_persons_own() {
        let said = for_a_person(crate::state::PAUSED_TOO_LONG);
        assert!(said.starts_with("You paused Waldo more than ten minutes ago. Nothing was done."), "{said}");
    }

    /// The lines are as Claude Code 2.1.340 printed them on a dead connection.
    #[test]
    fn a_run_that_cannot_reach_its_ai_says_so() {
        let retry = |attempt: u64, status: &str| {
            parse_line(&format!(
                r#"{{"type":"system","subtype":"api_retry","attempt":{attempt},"max_retries":10,"retry_delay_ms":2124,"error_status":{status},"error":"unknown","session_id":"abc"}}"#
            ))
        };
        assert!(retry(1, "null").is_empty() && retry(2, "null").is_empty(), "a short hiccup is not news");
        assert_eq!(
            retry(3, "null"),
            vec![Ev::Say("Claude Code cannot reach Anthropic. Check your internet connection. Trying again, 3 of 10.".into())]
        );
        assert_eq!(retry(4, "529"), vec![Ev::Say("Anthropic is busy. Trying again, 4 of 10.".into())]);
        assert_eq!(retry(5, "403"), vec![Ev::Say("Anthropic answered with error 403. Trying again, 5 of 10.".into())]);
    }

    #[test]
    fn every_agent_has_a_word_a_name_and_a_plan() {
        for a in Agent::ALL {
            assert_eq!(Agent::parse(a.id()), Some(a));
            assert_eq!(Agent::parse(&a.id().to_uppercase()), Some(a));
            assert!(!a.brand().is_empty() && !a.name().is_empty() && !a.plan().is_empty() && a.install_url().starts_with("https://"));
            if a != Agent::OpenCode {
                assert!(!a.api_keys().is_empty());
            }
        }
        assert_eq!(Agent::parse("Claude Code"), Some(Agent::Claude));
        assert_eq!(Agent::parse("agy"), Some(Agent::Gemini));
        assert_eq!(Agent::parse("Antigravity"), Some(Agent::Gemini));
        assert_eq!(Agent::parse("opencode"), Some(Agent::OpenCode));
        assert_eq!(Agent::parse("chatgpt"), Some(Agent::Codex));
        assert_eq!(Agent::parse("cursor"), None);
    }

    fn args(cmd: &Command) -> Vec<String> {
        cmd.get_args().map(|a| a.to_string_lossy().to_string()).collect()
    }

    fn dropped(cmd: &Command) -> Vec<String> {
        cmd.get_envs().filter(|(_, v)| v.is_none()).map(|(k, _)| k.to_string_lossy().to_string()).collect()
    }

    fn set(cmd: &Command, key: &str) -> Option<String> {
        cmd.get_envs()
            .find(|(k, _)| k.to_string_lossy() == key)
            .and_then(|(_, v)| v.map(|v| v.to_string_lossy().to_string()))
    }

    fn say_env() -> Vec<(String, String)> {
        vec![("WALDO_SAY".to_string(), "/tmp/say \"x\".json".to_string())]
    }

    #[test]
    fn a_claude_run_uses_the_plan_and_only_waldo() {
        let env = say_env();
        let server = Server { waldo: Path::new("/bin/waldo"), env: &env };
        let config = mcp_config(server.waldo, server.env);
        let parsed: Value = serde_json::from_str(&config).unwrap();
        assert_eq!(parsed["mcpServers"]["waldo"]["command"], "/bin/waldo");
        assert_eq!(parsed["mcpServers"]["waldo"]["args"][0], "mcp");
        assert_eq!(parsed["mcpServers"]["waldo"]["env"]["WALDO_SAY"], "/tmp/say \"x\".json");

        let task = Task { text: "add 2 and 2", resume: Some("abc"), model: None };
        let cmd = command(Agent::Claude, Path::new("/bin/claude"), &task, &server, Path::new("/tmp"));
        let args = args(&cmd);
        assert_eq!(&args[..2], ["-p", "add 2 and 2"]);
        for want in ["--strict-mcp-config", "--allowedTools", "mcp__waldo", "--resume", "abc", "stream-json"] {
            assert!(args.iter().any(|a| a == want), "has {want}");
        }
        for key in ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"] {
            assert!(dropped(&cmd).contains(&key.to_string()), "{key} is dropped, so the plan pays");
        }
        assert_eq!(cmd.get_current_dir(), Some(Path::new("/tmp")));
    }

    #[test]
    fn an_antigravity_run_uses_the_plan_and_its_folder() {
        let env = say_env();
        let server = Server { waldo: Path::new("/bin/waldo"), env: &env };
        let task = Task { text: "-open Notes", resume: Some("c-1"), model: Some("gemini-4-neon") };
        let cmd = command(Agent::Gemini, Path::new("/bin/agy"), &task, &server, Path::new("/w"));
        let cmd_args = args(&cmd);
        assert_eq!(&cmd_args[..2], ["-p", "-open Notes"]);
        for want in ["stream-json", "--disable-slash-commands", "--effort", "low", "--conversation", "c-1", "--model", "gemini-4-neon"] {
            assert!(cmd_args.iter().any(|a| a == want), "has {want}");
        }

        // Baked-in tier model IDs must NEVER receive a conflicting `--effort` flag.
        let baked_task = Task { text: "open Notes", resume: None, model: Some("gemini-4-neon-high") };
        let baked_args = args(&command_with_thinking(
            Agent::Gemini,
            Path::new("/bin/agy"),
            &baked_task,
            Some(Thinking::Low),
            &server,
            Path::new("/w"),
        ));
        assert!(baked_args.iter().any(|a| a == "gemini-4-neon-high"));
        assert!(!baked_args.iter().any(|a| a == "--effort"), "baked-in tier omits --effort: {baked_args:?}");

        // Orchestrator models do not support `--effort` and must omit it.
        let orch_task = Task { text: "open Notes", resume: None, model: Some("gemini-pro-orchestrator-neon") };
        let orch_args = args(&command_with_thinking(
            Agent::Gemini,
            Path::new("/bin/agy"),
            &orch_task,
            Some(Thinking::High),
            &server,
            Path::new("/w"),
        ));
        assert!(!orch_args.iter().any(|a| a == "--effort"), "orchestrator omits --effort: {orch_args:?}");

        // Extra-high thinking works on Neon and clamps cleanly to high on Carbon.
        let xhigh_neon = args(&command_with_thinking(
            Agent::Gemini,
            Path::new("/bin/agy"),
            &task,
            Some(Thinking::XHigh),
            &server,
            Path::new("/w"),
        ));
        assert!(xhigh_neon.windows(2).any(|w| w == ["--effort", "xhigh"]), "neon accepts xhigh: {xhigh_neon:?}");
        let carbon_task = Task { text: "open Notes", resume: None, model: Some("gemini-4-carbon") };
        let xhigh_carbon = args(&command_with_thinking(
            Agent::Gemini,
            Path::new("/bin/agy"),
            &carbon_task,
            Some(Thinking::XHigh),
            &server,
            Path::new("/w"),
        ));
        assert!(xhigh_carbon.windows(2).any(|w| w == ["--effort", "high"]), "carbon clamps xhigh to high: {xhigh_carbon:?}");

        let default_task = Task { text: "open Notes", resume: None, model: None };
        let default_args = args(&command(Agent::Gemini, Path::new("/bin/agy"), &default_task, &server, Path::new("/w")));
        assert!(default_args.iter().any(|a| a == AGY_MODEL), "defaults to {AGY_MODEL}");
        assert_eq!(set(&cmd, "WALDO_SAY").as_deref(), Some("/tmp/say \"x\".json"), "Waldo's server gets the run's environment");
        for key in ["GEMINI_API_KEY", "AGY_ADC_AUTH"] {
            assert!(dropped(&cmd).contains(&key.to_string()), "{key} is dropped");
        }
        assert_eq!(cmd.get_current_dir(), Some(Path::new("/w")));

        let config: Value = serde_json::from_str(&agy_mcp_config(Path::new("/bin/waldo"))).unwrap();
        assert_eq!(config["mcpServers"]["waldo"]["command"], "/bin/waldo");
        assert_eq!(config["mcpServers"]["waldo"]["args"][0], "mcp");
        assert_eq!(config["mcpServers"]["waldo"]["timeoutSeconds"], 900);
        assert!(instructions().contains("MCP server named waldo") && instructions().contains("Hard stops"));
    }

    #[test]
    fn a_codex_run_uses_the_plan_and_only_waldo() {
        let env = say_env();
        let server = Server { waldo: Path::new("/Applications/Waldo.app/Contents/Helpers/waldo"), env: &env };
        let task = Task { text: "--help me", resume: Some("t-9"), model: None };
        let cmd = command(Agent::Codex, Path::new("/bin/codex"), &task, &server, Path::new("/h"));
        let args = args(&cmd);
        assert_eq!(&args[..3], ["exec", "--json", "--skip-git-repo-check"]);
        let servers = args.iter().find(|a| a.starts_with("mcp_servers=")).expect("Waldo replaces the MCP servers");
        assert!(servers.contains(r#"command="/Applications/Waldo.app/Contents/Helpers/waldo""#));
        assert!(servers.contains(r#"default_tools_approval_mode="approve""#) && servers.contains("required=true"));
        assert!(servers.contains(r#""WALDO_SAY"="/tmp/say \"x\".json""#), "{servers}");
        assert!(args.iter().any(|a| a.starts_with("developer_instructions=\"You were started from Waldo")));
        let tail: Vec<&str> = args[args.len() - 4..].iter().map(String::as_str).collect();
        assert_eq!(tail, ["resume", "t-9", "--", "--help me"], "the task cannot be read as a flag");
        for key in ["OPENAI_API_KEY", "CODEX_API_KEY"] {
            assert!(dropped(&cmd).contains(&key.to_string()), "{key} is dropped");
        }
    }

    #[test]
    fn antigravity_settings_gain_one_rule_and_keep_the_rest() {
        let fresh: Value = serde_json::from_str(&agy_settings("").unwrap().unwrap()).unwrap();
        assert_eq!(fresh, json!({"permissions": {"allow": ["mcp(waldo/*)"]}}));

        let theirs = r#"{"colorScheme":"dark","permissions":{"allow":["command(git)"],"ask":["mcp(sql/x)"]}}"#;
        let merged: Value = serde_json::from_str(&agy_settings(theirs).unwrap().unwrap()).unwrap();
        assert_eq!(merged["colorScheme"], "dark");
        assert_eq!(merged["permissions"]["allow"], json!(["command(git)", "mcp(waldo/*)"]));
        assert_eq!(merged["permissions"]["ask"], json!(["mcp(sql/x)"]));

        assert_eq!(agy_settings(r#"{"permissions":{"allow":["mcp(waldo/*)"]}}"#).unwrap(), None);
        assert_eq!(agy_settings(r#"{"permissions":{"allow":["mcp(*)"]}}"#).unwrap(), None);
        assert!(agy_settings(r#"{"modelProvider":"gemini"}"#).unwrap_err().contains("API key"));
        assert!(agy_settings(r#"{"permissions":{"deny":["mcp(waldo/click)"]}}"#).unwrap_err().contains("deny"));
        assert!(agy_settings("{ // a comment\n}").is_err());
        assert!(agy_settings(r#"{"permissions":{"allow":"mcp(waldo/*)"}}"#).is_err());
    }

    #[test]
    fn a_login_comes_before_a_key_and_claude_before_antigravity() {
        use Standing::*;
        let pick = |have: &[(Agent, Standing)]| first_choice(|a| have.iter().find(|(b, _)| *b == a).map(|(_, s)| *s));
        assert_eq!(pick(&[(Agent::Gemini, Login), (Agent::Claude, Login)]), Some(Agent::Claude));
        assert_eq!(pick(&[(Agent::Gemini, Login)]), Some(Agent::Gemini));
        assert_eq!(pick(&[(Agent::Gemini, SavedKey), (Agent::Claude, Login)]), Some(Agent::Claude), "a login needs no key");
        assert_eq!(pick(&[(Agent::Claude, EnvKey), (Agent::Gemini, Login)]), Some(Agent::Gemini));
        assert_eq!(pick(&[(Agent::Claude, MaybeLogin), (Agent::Gemini, Login)]), Some(Agent::Gemini), "a sure login first");
        assert_eq!(pick(&[(Agent::OpenCode, Installed), (Agent::Gemini, SavedKey)]), Some(Agent::Gemini));
        assert_eq!(pick(&[(Agent::Grok, SavedKey)]), Some(Agent::Grok));
        assert_eq!(pick(&[]), None);
    }

    /// The whole path with real files: a scratch HOME holds the AIs, and the
    /// last look says who is signed in.
    #[test]
    #[allow(clippy::disallowed_methods)]
    fn the_first_ai_signed_in_runs_and_a_pick_wins() {
        use std::os::unix::fs::PermissionsExt;
        let _turn = crate::state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("waldo-choice-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let vars = ["WALDO_HOME", "WALDO_CLAUDE", "WALDO_AGY", "WALDO_CODEX", "WALDO_OPENCODE", "WALDO_FORCE_CLI", "ANTHROPIC_API_KEY", "GEMINI_API_KEY", "GOOGLE_API_KEY"];
        let was: Vec<_> = vars.iter().map(|k| (*k, std::env::var_os(k))).collect();
        for k in vars {
            std::env::remove_var(k);
        }
        std::env::set_var("WALDO_HOME", &root);
        // Signed out for good, so asking again changes nothing.
        let fake = |name: &str| {
            let bin = root.join(name);
            std::fs::write(&bin, "#!/bin/sh\necho '{\"loggedIn\":false}'\necho 'Error: not signed in' >&2\nexit 1\n").unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            bin
        };
        std::env::set_var("WALDO_CLAUDE", fake("claude"));
        std::env::set_var("WALDO_AGY", fake("agy"));
        let look = |claude: bool, agy: bool| {
            let one = |a: Agent, on: bool| {
                json!({ "id": a.id(), "brand": a.brand(), "name": a.name(), "interface": "cli_stream", "discovery_source": "t",
                        "ready": on, "signed_in": on, "status_error": if on { None } else { Some(a.signed_out()) } })
            };
            let v = json!({ "version": 2, "fetched_at": 1, "fingerprint": "", "degraded": false,
                            // This Mac may have the others too.
                            "harnesses": [one(Agent::Claude, claude), one(Agent::Gemini, agy), one(Agent::OpenCode, false), one(Agent::Codex, false)] });
            std::fs::write(crate::discovery::cache_file(), v.to_string()).unwrap();
        };
        let runs_on = || resolve_backend(None, None, None).map(|(a, b)| (a, matches!(b, Backend::Cli { .. })));

        look(true, true);
        assert_eq!(runs_on(), Ok((Agent::Claude, true)));
        std::env::set_var("ANTHROPIC_API_KEY", "sk-test-not-a-key");
        assert_eq!(runs_on(), Ok((Agent::Claude, true)), "a key in the shell does not take over from a plan");
        look(false, true);
        assert_eq!(runs_on(), Ok((Agent::Gemini, true)), "signed out of Claude Code, so Antigravity");
        look(false, false);
        assert_eq!(runs_on(), Ok((Agent::Claude, false)), "a key is the last way");
        std::env::remove_var("ANTHROPIC_API_KEY");
        let why = runs_on().unwrap_err();
        assert!(why.contains("Claude Code is installed, but signed out") && why.contains("agy login"), "{why}");
        assert!(!Agent::Claude.is_ready() && Agent::Claude.ready_source().is_none());

        look(true, true);
        choose(Agent::Gemini).unwrap();
        assert_eq!(runs_on(), Ok((Agent::Gemini, true)), "the pick wins");
        look(true, false);
        let why = runs_on().unwrap_err();
        assert!(why.contains("Antigravity CLI is installed, but signed out"), "a pick is not moved to another AI: {why}");
        crate::keys::set_key(Agent::Gemini, "test-not-a-key").unwrap();
        assert_eq!(runs_on(), Ok((Agent::Gemini, false)), "a key saved in Waldo is a pick too");

        for (k, v) in was {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_lost_login_reads_in_plain_words() {
        assert_eq!(login_lost(Agent::Claude, "Not logged in · Please run /login"), Some(Agent::Claude.signed_out()));
        assert_eq!(login_lost(Agent::Gemini, "The run failed: Error: not signed in"), Some(Agent::Gemini.signed_out()));
        assert_eq!(login_lost(Agent::Claude, "usage limit reached"), None);
    }

    #[test]
    fn settings_keep_their_mode_and_their_link() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("waldo-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let (real, link, new) = (dir.join("real.json"), dir.join("link.json"), dir.join("new.json"));
        std::fs::write(&real, "{}").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o640)).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        write_whole(&link, "{\"a\":1}").unwrap();
        assert!(link.is_symlink() && std::fs::read_to_string(&real).unwrap() == "{\"a\":1}");
        assert_eq!(mode(&real), 0o640);
        write_whole(&new, "x").unwrap();
        assert_eq!(mode(&new), 0o600);
        assert_eq!(read_settings(&dir.join("none")), Ok(String::new()));
        std::fs::write(&new, [0xff, 0xfe]).unwrap();
        assert!(read_settings(&new).is_err(), "a file Waldo cannot read is not an empty one");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3, "nothing half written is left");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn codex_runs_only_on_chatgpt() {
        assert!(codex_signed_in("\nLogged in using ChatGPT\n").is_ok());
        assert!(codex_signed_in("API key configured - sk-proj-***ABCD\n").unwrap_err().contains("ChatGPT plan"));
        assert!(codex_signed_in("Not logged in").unwrap_err().contains("codex login"));
        assert!(codex_signed_in("Logged in using Amazon Bedrock API key").is_err());
        assert!(codex_signed_in("").is_err());
    }

    /// Lines as Antigravity CLI 1.4.4 printed them.
    #[test]
    fn an_antigravity_stream_parses_into_events() {
        let lines = [
            r#"{"event":"init","conversation_id":"73fb","init":{"cwd":"/w","tools":["call_mcp_tool"]}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"73fb","step_index":0,"state":"DONE","step_type":"user_input"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"73fb","step_index":1,"state":"DONE","step_type":"agent_response","duration_seconds":5.1}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"73fb","step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","parameters":{"Path":"/Users/me/.gemini/antigravity-cli/mcp/waldo/app.json"}}}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"73fb","step_index":2,"state":"DONE","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","parameters":{"Path":"/Users/me/.gemini/antigravity-cli/mcp/waldo/app.json"},"output":"1 lines"}}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"73fb","step_index":3,"state":"ACTIVE","step_type":"agent_response","text_delta":"Looking at the "}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"73fb","step_index":3,"state":"ACTIVE","step_type":"agent_response","text_delta":"apps now."}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"73fb","step_index":4,"state":"ACTIVE","step_type":"tool","tool_name":"call_mcp_tool","tool_info":{"name":"call_mcp_tool","parameters":{"Arguments":{"action":"list"},"ServerName":"waldo","ToolName":"app"}}}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"73fb","step_index":4,"state":"DONE","step_type":"tool","tool_name":"call_mcp_tool","tool_info":{"name":"call_mcp_tool","parameters":{"Arguments":{"action":"list"},"ServerName":"waldo","ToolName":"app"},"output":"running apps"}}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"73fb","step_index":40,"state":"ACTIVE","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","parameters":{"Path":"/Users/me/.gemini/antigravity-cli/brain/73f9/.system_generated/steps/4/media_0.jpg"}}}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"73fb","step_index":5,"state":"ACTIVE","step_type":"tool","tool_name":"call_mcp_tool","tool_info":{"name":"call_mcp_tool","parameters":{"Arguments":{"label":"Pay"},"ServerName":"waldo","ToolName":"click"}}}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"73fb","step_index":5,"state":"ERROR","step_type":"tool","tool_name":"call_mcp_tool","tool_info":{"name":"call_mcp_tool","parameters":{"Arguments":{"label":"Pay"},"ServerName":"waldo","ToolName":"click"},"error":{"type":"TOOL_ERROR","message":"The user said no. Nothing was done. Do not retry it.\nMore orders."}}}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"73fb","step_index":6,"state":"ACTIVE","step_type":"agent_response","text_delta":"There are 12 apps"}}"#,
            r#"{"event":"step_update","step_update":{"conversation_id":"73fb","step_index":6,"state":"DONE","step_type":"agent_response","text_delta":", Chrome in front.\n"}}"#,
            r#"{"event":"result","result":{"conversation_id":"73fb","status":"SUCCESS","response":"There are 12 apps, Chrome in front.\n","duration_seconds":30.9,"num_turns":1}}"#,
        ];
        let mut r = Reader::new(Agent::Gemini);
        let evs: Vec<Ev> = lines.iter().flat_map(|l| r.line(l)).collect();
        assert_eq!(
            evs,
            vec![
                Ev::Session("73fb".into()),
                Ev::Say("Looking at the apps now.".into()),
                Ev::Tool("app list".into()),
                Ev::Tool("click \"Pay\"".into()),
                Ev::ToolError("You said no. Nothing was done.".into()),
                Ev::Say("There are 12 apps, Chrome in front.".into()),
                Ev::Session("73fb".into()),
                Ev::Done { ok: true, note: "Done in 31 seconds, 2 steps.".into(), answer: "There are 12 apps, Chrome in front.".into() },
            ]
        );
        assert!(r.done() && r.end().is_empty());

        let mut r = Reader::new(Agent::Gemini);
        let refused = r#"{"event":"result","result":{"conversation_id":"c","status":"SUCCESS","response":"","denied_actions":[{"action":"mcp","display_name":"CallMcpTool"}]}}"#;
        assert!(matches!(&r.line(refused)[1], Ev::Done { ok: false, note, .. } if note == "The task is not finished. Antigravity CLI refused: mcp."));
        let mut r = Reader::new(Agent::Gemini);
        let around = r#"{"event":"result","result":{"conversation_id":"c","status":"SUCCESS","response":"Done another way.","denied_actions":[{"action":"command"}]}}"#;
        assert!(matches!(&r.line(around)[1], Ev::Done { ok: true, note, .. } if note.ends_with("Antigravity CLI refused: command.")));
        let mut r = Reader::new(Agent::Gemini);
        let never = r#"{"event":"result","result":{"conversation_id":"","status":"ERROR","error":"invalid model selection"}}"#;
        assert!(matches!(&r.line(never)[..], [Ev::Done { ok: false, .. }]), "an empty id is no thread to carry on");
        let mut r = Reader::new(Agent::Gemini);
        let failed = r#"{"event":"result","result":{"conversation_id":"c","status":"ERROR","error":{"message":"quota used up"}}}"#;
        assert!(matches!(&r.line(failed)[1], Ev::Done { ok: false, note, .. } if note.contains("quota used up")));
    }

    /// Lines in the shapes of Codex's exec_events.rs.
    #[test]
    fn a_codex_stream_parses_into_events() {
        let lines = [
            r#"{"type":"thread.started","thread_id":"t-1"}"#,
            r#"{"type":"turn.started"}"#,
            r#"{"type":"item.completed","item":{"id":"i0","type":"reasoning","text":"hm"}}"#,
            r#"{"type":"item.completed","item":{"id":"i1","type":"agent_message","text":"Opening Notes."}}"#,
            r#"{"type":"item.started","item":{"id":"i2","type":"mcp_tool_call","server":"waldo","tool":"app","arguments":{"action":"open","name":"Notes"},"result":null,"error":null,"status":"in_progress"}}"#,
            r#"{"type":"item.completed","item":{"id":"i2","type":"mcp_tool_call","server":"waldo","tool":"app","arguments":{"action":"open","name":"Notes"},"result":{"content":[{"type":"text","text":"opened"}],"structured_content":null},"error":null,"status":"completed"}}"#,
            r#"{"type":"item.started","item":{"id":"i3","type":"mcp_tool_call","server":"waldo","tool":"click","arguments":{"label":"Delete"},"status":"in_progress"}}"#,
            r#"{"type":"item.completed","item":{"id":"i3","type":"mcp_tool_call","server":"waldo","tool":"click","arguments":{"label":"Delete"},"result":{"content":[{"type":"text","text":"The user said no. Nothing was done. Do not retry it."}]},"error":null,"status":"failed"}}"#,
            r#"{"type":"item.started","item":{"id":"i4","type":"command_execution","command":"bash -lc ls","aggregated_output":"","exit_code":null,"status":"in_progress"}}"#,
            r#"{"type":"item.completed","item":{"id":"i5","type":"agent_message","text":"Notes is open."}}"#,
            r#"{"type":"turn.completed","usage":{"input_tokens":10,"cached_input_tokens":0,"output_tokens":5,"reasoning_output_tokens":0}}"#,
        ];
        let mut r = Reader::new(Agent::Codex);
        let evs: Vec<Ev> = lines.iter().flat_map(|l| r.line(l)).collect();
        assert_eq!(&evs[..6], &[
            Ev::Session("t-1".into()),
            Ev::Say("Opening Notes.".into()),
            Ev::Tool("app open Notes".into()),
            Ev::Tool("click \"Delete\"".into()),
            Ev::ToolError("You said no. Nothing was done.".into()),
            Ev::Tool("$ bash -lc ls".into()),
        ]);
        assert_eq!(evs[6], Ev::Say("Notes is open.".into()));
        assert!(matches!(&evs[7], Ev::Done { ok: true, note, answer } if note.ends_with("3 steps.") && answer == "Notes is open."));

        let mut r = Reader::new(Agent::Codex);
        let failed = r#"{"type":"turn.failed","error":{"message":"usage limit reached"}}"#;
        assert!(matches!(&r.line(failed)[0], Ev::Done { ok: false, note, .. } if note.contains("usage limit reached")));

        let mut r = Reader::new(Agent::Codex);
        assert!(r.line(r#"{"type":"error","message":"stream disconnected"}"#).is_empty());
        assert!(matches!(&r.end()[0], Ev::Done { ok: false, note, .. } if note.contains("stream disconnected")));
    }
}
