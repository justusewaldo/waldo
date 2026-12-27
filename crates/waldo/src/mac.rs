//! The command line on macOS: every subcommand but `mcp`.

use std::process::ExitCode;
use serde_json::{json, Value};
use waldo_runtime::acp::ThinkingCapability;
use waldo_runtime::discovery;
use waldo_runtime::env;
use waldo_runtime::exec::Executor;
use waldo_runtime::gate::Policy;
use waldo_runtime::harness::{self, Agent, Target, Thinking};
use waldo_runtime::session;
use waldo_runtime::{apps, ax, exhaust, input, overlay, panel, screen, spend, state};

fn yes_no(v: bool) -> &'static str {
    if v {
        "granted"
    } else {
        "NOT granted"
    }
}

fn status() {
    discovery::look_once();
    if waldo_runtime::android::env_enabled() {
        let addr = waldo_runtime::android::bridge_addr();
        match waldo_runtime::android::rpc_call(&json!({"cmd": "status"}), std::time::Duration::from_secs(3)) {
            Ok(resp) => {
                println!("Target platform:   Android ({addr})");
                println!(
                    "Accessibility:     {}",
                    yes_no(resp["accessibility"].as_bool().unwrap_or(false))
                );
                println!(
                    "Overlay HUD:       {}",
                    if resp["overlay"].as_bool().unwrap_or(false) { "active on tablet" } else { "hidden" }
                );
                println!(
                    "Display 1:         {}x{} pixels",
                    resp["width"].as_i64().unwrap_or(2560),
                    resp["height"].as_i64().unwrap_or(1600)
                );
                println!(
                    "In front:          {} ({})",
                    resp["front_label"].as_str().unwrap_or("unknown"),
                    resp["front_pkg"].as_str().unwrap_or("unknown")
                );
            }
            Err(e) => {
                println!("Target platform:   Android ({addr})");
                println!("Android bridge:    OFFLINE ({e})");
            }
        }
    } else {
        println!("Accessibility:     {}", yes_no(ax::trusted()));
        println!("Screen Recording:  {}", yes_no(screen::can_capture()));
        println!("Post events:       {}", yes_no(input::can_post()));
        match panel::find() {
            Some(path) => println!("Gate panel:        {}", path.display()),
            None => println!("Gate panel:        NOT built. Run `waldo grant`."),
        }
        println!("Overlay:           {}", overlay::describe());
        for d in screen::displays() {
            println!(
                "Display {}:         {}x{} points at {},{}, {}x real pixels",
                d.index, d.bounds.w, d.bounds.h, d.bounds.x, d.bounds.y, d.native
            );
        }
        match apps::frontmost() {
            Some(a) => println!("In front:          {} ({})", a.name, a.bundle),
            None => println!("In front:          unknown"),
        }
    }
    println!("Idle:              {:.0} seconds", input::idle_seconds());
    match Policy::load() {
        Ok(_) => println!("Gate policy:       ok"),
        Err(e) => println!("Gate policy:       BROKEN. Nothing will run. {e}"),
    }
    if state::stopped() {
        println!("Stop switch:       ON ({})", state::stop_reason());
    } else {
        println!("Stop switch:       off");
    }
    println!("Paused:            {}", if state::paused() { "yes. `waldo play` carries on." } else { "no" });
    let zone = |z: state::Zone| if state::zone_on(z) { "on" } else { "off" };
    println!(
        "Stop zones:        top-left corner {}, right edge {} (`waldo corner`, `waldo edge`)",
        zone(state::Zone::Corner),
        zone(state::Zone::Edge)
    );
    println!(
        "Records:           {} ({} sessions). `waldo sessions`, `waldo history`",
        waldo_runtime::store::dir().display(),
        waldo_runtime::store::session_ids().len()
    );
    if waldo_runtime::trace::enabled() {
        println!("Traces:            ON, in each run's folder. `waldo traces`, `waldo usage`");
    } else {
        println!("Traces:            off. No screenshots are kept. `waldo traces on` records every run in full.");
    }
    println!("Google spend:      {}. `waldo budget`", spend::load().line());
    if state::bypassed() {
        println!("Bypass mode:       ON (hard stops do not ask)");
    } else {
        println!("Bypass mode:       off");
    }
    let ex = exhaust::Exhaust::load();
    if exhaust::enabled() {
        println!(
            "Exhaust:           ON ({} controls, {} fields across {} scopes)",
            ex.total_controls(),
            ex.total_fields(),
            ex.controls.len()
        );
    } else {
        println!("Exhaust:           off");
    }
    match session::current() {
        Some(t) => {
            let on = t["agent"].as_str().and_then(Agent::parse).map(Agent::name).unwrap_or("an AI");
            let doing = if t["state"] == "running" { format!("running on {on}") } else { "waiting in Waldo's box".to_string() };
            println!("Task:              {doing} (process {})", t["pid"]);
        }
        None => println!("Task:              none"),
    }
    println!("State folder:      {}", state::dir().display());
    let proxy = env::current_sanitize_plan();
    if !proxy.remove.is_empty() {
        println!(
            "Proxy hygiene:     auto-stripping {} dead/stale env var(s) ({})",
            proxy.remove.len(),
            proxy.remove.join(", ")
        );
    }
    match harness::resolve_target(None, None, None) {
        Ok((Target::BuiltIn(agent), backend)) => {
            let direct = harness::api_key(agent).is_some() || !agent.has_cli();
            let model = agent.resolve_model(None, direct);
            let thinking = agent.resolve_thinking(None);
            let via = match &backend {
                harness::Backend::Cli { bin, .. } => bin.display().to_string(),
                harness::Backend::Acp { spec, .. } => format!("{} (ACP)", spec.bin.display()),
                harness::Backend::DirectApi { .. } => "direct API".to_string(),
            };
            println!(
                "Tasks run on:      {}, on your {} ({via})",
                agent.active_name(),
                agent.active_plan()
            );
            let levels = harness::thinking_levels_for(agent, &model, direct);
            let levels_note = if levels.is_empty() {
                "none".to_string()
            } else {
                format!("{} [{}]", thinking.id(), levels.join("/"))
            };
            println!(
                "Model / Thinking:  {} ({model}) · thinking {levels_note} (`waldo model`, `waldo thinking`)",
                harness::model_label(agent, &model),
            );
        }
        Ok((Target::Acp(h), _)) => {
            println!(
                "Tasks run on:      {} ({}, ACP: {})",
                h.name,
                Target::Acp(h.clone()).active_plan(),
                h.bin.as_deref().unwrap_or("")
            );
        }
        Err(why) => println!("Tasks run on:      nothing yet. {why}"),
    }
    let mut found: Vec<String> = Agent::ALL
        .iter()
        .map(|a| {
            let status = if harness::api_key(*a).is_some() {
                "key"
            } else if a.find().is_some() && !a.login_ready() {
                "not ready"
            } else if *a == Agent::OpenCode && a.find().is_some() {
                "acp"
            } else if a.find().is_some() {
                "cli"
            } else {
                "off"
            };
            format!("{} ({status})", a.id())
        })
        .collect();
    for extra in discovery::extra_runnable_acp_harnesses(false) {
        found.push(format!("{} ({})", extra.id, if extra.acp_spec().is_some() { "acp" } else { "cli" }));
    }
    println!("AIs:               {}. `waldo discover`, `waldo use`, or `waldo key`.", found.join(", "));
    // Waldo.app writes what it last saw from macOS.
    if let Some(v) = std::fs::read_to_string(state::dir().join("app.json")).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
        // Older builds of the app wrote "claude" for the AI.
        let ai = v["agent"] == true || v["claude"] == true;
        let missing: Vec<&str> = [(v["accessibility"] == true, "Accessibility"), (v["screen_recording"] == true, "Screen Recording"), (ai, "an AI")]
            .iter()
            .filter(|(ok, _)| !ok)
            .map(|(_, name)| *name)
            .collect();
        let when = v["checked"].as_str().unwrap_or("");
        if missing.is_empty() {
            println!("Waldo.app:         ready (checked {when})");
        } else {
            println!("Waldo.app:         needs {} (checked {when})", missing.join(", "));
        }
    }
}

/// The grants as one line of JSON, for Waldo.app. It asks from a fresh
/// process because macOS does not tell a running app about a grant it gave
/// after the app started.
///
/// With `cached_only == true` (`--cached`), returns immediately using cached
/// discovery metadata without running any subprocess probes.
fn status_json(refresh: bool, cached_only: bool) {
    let snap = if cached_only {
        discovery::load_cached()
    } else {
        Some(discovery::discover(refresh))
    };
    let proxy = env::current_sanitize_plan();
    let mut agents: Vec<Value> = Agent::ALL
        .iter()
        .map(|a| {
            let has_key = harness::api_key(*a).is_some();
            let has_cli = a.find().is_some();
            let direct_mode = has_key || !a.has_cli();
            let lookup_id = if has_key { format!("{}-api", a.id()) } else { a.id().to_string() };
            let disc = snap
                .as_ref()
                .and_then(|s| s.harnesses.iter().find(|h| h.id.eq_ignore_ascii_case(&lookup_id)));
            let model = a.resolve_model(None, direct_mode);
            let thinking = a.resolve_thinking(None);
            let thinking_levels = harness::thinking_levels_for(*a, &model, direct_mode);
            let models: Vec<Value> = harness::discovered_models_from_snapshot(snap.as_ref(), *a, direct_mode)
                .into_iter()
                .map(|m| {
                    json!({
                        "id": m.id,
                        "label": m.label,
                        "note": m.note,
                        "thinking_levels": m.thinking.ui_levels(),
                    })
                })
                .collect();
            json!({
                "id": a.id(),
                "brand": a.brand(),
                "name": a.active_name(),
                "plan": a.active_plan(),
                "path": a.ready_source(),
                "url": a.install_url(),
                "key_url": a.key_url(),
                "has_key": has_key,
                "has_cli": has_cli,
                "interface": disc.map(|h| h.interface.as_str()).unwrap_or(if direct_mode { "direct_http" } else if *a == Agent::OpenCode { "acp" } else { "cli_stream" }),
                "discovery_source": disc.map(|h| h.discovery_source.as_str()).unwrap_or("fallback"),
                "version": disc.and_then(|h| h.version.clone()),
                "ready_error": disc.and_then(|h| h.status_error.clone()),
                "model": model,
                "model_label": harness::model_label(*a, &model),
                "thinking": thinking.id(),
                "thinking_label": thinking.label(),
                "thinking_levels": thinking_levels,
                "models": models,
            })
        })
        .collect();

    let extra_acp = snap
        .as_ref()
        .map(discovery::extra_runnable_acp_harnesses_in)
        .unwrap_or_default();
    for extra in &extra_acp {
        agents.push(discovery::custom_harness_status_json(extra));
    }

    let active_id = if cached_only {
        match harness::chosen_id() {
            Some(id) => {
                if let Some(a) = Agent::parse(&id) {
                    harness::resolve_backend(Some(a), None, None).ok().map(|(a, _)| a.id().to_string())
                } else {
                    extra_acp
                        .iter()
                        .find(|h| h.id.eq_ignore_ascii_case(&id))
                        .map(|h| h.id.clone())
                }
            }
            // Before the first look, an AI that is installed may be signed out.
            None if snap.is_none() => None,
            None => harness::resolve_backend(None, None, None)
                .ok()
                .map(|(a, _)| a.id().to_string())
                .or_else(|| extra_acp.first().map(|h| h.id.clone())),
        }
    } else {
        harness::resolve_target(None, None, None)
            .ok()
            .map(|(t, _)| t.id().to_string())
    };
    let v = json!({
        "accessibility": ax::trusted(),
        "screen_recording": screen::can_capture(),
        "post_events": input::can_post(),
        "stopped": state::stopped(),
        "paused": state::paused(),
        "bypass": state::bypassed(),
        "traces": waldo_runtime::trace::enabled(),
        "corner_stop": state::zone_on(state::Zone::Corner),
        "edge_stop": state::zone_on(state::Zone::Edge),
        "steer_waiting": state::steer_waiting(),
        "exhaust": exhaust::enabled(),
        "spend": spend::load().line(),
        "proxy_sanitized": !proxy.remove.is_empty(),
        "task": session::current(),
        "agent": active_id,
        // False until Waldo has looked at the AIs on this Mac once.
        "looked": snap.is_some(),
        "chosen": harness::chosen_id(),
        "agents": agents,
        // For Waldo.app builds from before there was a choice.
        "claude": harness::find_claude().map(|p| p.display().to_string()),
    });
    println!("{v}");
}

fn format_thinking_cap(cap: &ThinkingCapability) -> String {
    match cap {
        ThinkingCapability::None => "none".to_string(),
        ThinkingCapability::SeparateEffort { levels, default_level } => match default_level {
            Some(def) => format!("{} (default: {def})", levels.join("/")),
            None => levels.join("/"),
        },
        ThinkingCapability::BakedInModelId { level, .. } => format!("fixed:{level}"),
    }
}

/// `waldo discover [--refresh] [--json]`: probe installed ACP harnesses, native
/// CLIs, and configured direct APIs to inspect readiness, interfaces, and
/// emitted model capabilities at runtime.
fn discover_cmd(args: &[String]) -> ExitCode {
    let refresh = args.iter().any(|a| matches!(a.as_str(), "--refresh" | "-r" | "refresh"));
    let as_json = args.iter().any(|a| matches!(a.as_str(), "--json" | "json"));
    let snap = discovery::discover(refresh);
    let proxy = env::current_sanitize_plan();

    if as_json {
        let out = json!({
            "version": snap.version,
            "fetched_at": snap.fetched_at,
            "degraded": snap.degraded,
            "cache_file": discovery::cache_file().display().to_string(),
            "proxy_sanitized": {
                "dead_proxies": proxy.dead_proxies,
                "stale_ca": proxy.stale_ca,
            },
            "harnesses": snap.harnesses,
        });
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
        return ExitCode::SUCCESS;
    }

    if !proxy.remove.is_empty() {
        println!(
            "Proxy hygiene: sanitized {} dead/stale env var(s): {}",
            proxy.remove.len(),
            proxy.remove.join(", ")
        );
    }
    println!(
        "Runtime discovery ({} harness(es), cache: {}):",
        snap.harnesses.len(),
        discovery::cache_file().display()
    );
    for h in &snap.harnesses {
        let ver = h.version.as_deref().map(|v| format!(" v{v}")).unwrap_or_default();
        let status = if h.ready { "ready" } else { "NOT ready" };
        let plan = h.plan.as_deref().map(|p| format!(" · plan: {p}")).unwrap_or_default();
        println!(
            "\n  {} ({}{ver}) [{}, source: {}, {status}{plan}]",
            h.id,
            h.name,
            h.interface.as_str(),
            h.discovery_source
        );
        if let Some(bin) = &h.bin {
            println!("    bin:    {bin}");
        }
        if let Some(err) = &h.status_error {
            println!("    error:  {err}");
        }
        if !h.aliases.is_empty() {
            let pairs: Vec<String> = h.aliases.iter().map(|(k, v)| format!("{k} -> {v}")).collect();
            println!("    aliases: {}", pairs.join(", "));
        }
        let main_models = h.picker_models();
        let shown = main_models.len().min(12);
        for m in main_models.iter().take(shown) {
            let ctx = m
                .context_window
                .map(|c| format!(" · {}k ctx", c / 1000))
                .unwrap_or_default();
            println!(
                "    - {:<42} {:<24} thinking: {}{ctx}",
                m.id,
                harness::cut(&m.label, 24),
                format_thinking_cap(&m.thinking)
            );
        }
        if main_models.len() > shown {
            println!("    ... and {} more model(s) (pass --json to list all)", main_models.len() - shown);
        }
        if !h.variant_models.is_empty() {
            println!("    variants: {} fixed-effort model ID(s) emitted via ACP", h.variant_models.len());
        }
    }
    println!("\nRun `waldo discover --refresh` to re-probe live, or `waldo discover --json` for full machine-readable output.");
    ExitCode::SUCCESS
}

fn active_or_default_agent() -> Agent {
    harness::resolve(None)
        .ok()
        .map(|(a, _)| a)
        .or_else(harness::chosen)
        .unwrap_or(Agent::Claude)
}

fn print_provider_models(agent: Agent) {
    let direct = harness::api_key(agent).is_some() || !agent.has_cli();
    let current_model = agent.resolve_model(None, direct);
    let current_thinking = agent.resolve_thinking(None);
    println!(
        "{} ({}) · active model: {} ({current_model}) · thinking: {}",
        agent.brand(),
        agent.active_name(),
        harness::model_label(agent, &current_model),
        current_thinking.label()
    );
    for m in harness::discovered_models_for(agent, direct) {
        let mark = if m.id.eq_ignore_ascii_case(&current_model) { "*" } else { " " };
        let cap = format_thinking_cap(&m.thinking);
        println!("  {mark} {:<44} {:<24} [thinking: {cap}] {}", m.id, harness::cut(&m.label, 24), m.note);
    }
}

/// `waldo use [AI] [MODEL] [THINKING]`: with no word, shows the AI tasks run on and the
/// others. With one, picks it for every task after.
fn use_agent(args: &[String]) -> ExitCode {
    // Someone who just signed in should not be told they are signed out.
    let stale = args.first().and_then(|w| Agent::parse(w)).is_some_and(|a| !a.is_ready() && a.find().is_some());
    if stale {
        let _ = discovery::discover(true);
    }
    discovery::look_once();
    let Some(word) = args.first() else {
        let current_id = harness::resolve_target(None, None, None).ok().map(|(t, _)| t.id().to_string());
        for a in Agent::ALL {
            let mark = if current_id.as_deref() == Some(a.id()) { "*" } else { " " };
            let direct = harness::api_key(a).is_some() || !a.has_cli();
            let model = a.resolve_model(None, direct);
            let thinking = a.resolve_thinking(None);
            let place = a.ready_source().unwrap_or_else(|| {
                if a.find().is_some() {
                    harness::not_ready(a)
                } else if a == Agent::OpenCode {
                    format!("not configured. {}", a.sign_in())
                } else if a.has_cli() {
                    format!("not configured. Set key: `waldo key {} <KEY>` or get CLI: {}", a.id(), a.install_url())
                } else {
                    format!("not configured. Set key: `waldo key {} <KEY>` ({})", a.id(), a.key_url())
                }
            });
            println!(
                "{mark} {:<10} {:<15} [model: {:<20} thinking: {:<6}] {place}",
                a.id(),
                a.active_name(),
                harness::cut(&harness::model_label(a, &model), 20),
                thinking.id()
            );
        }
        for extra in discovery::extra_runnable_acp_harnesses(false) {
            let mark = if current_id.as_deref() == Some(extra.id.as_str()) { "*" } else { " " };
            let model = harness::chosen_model_for_id(&extra.id)
                .or_else(|| extra.current_model.clone())
                .unwrap_or_default();
            let thinking = harness::chosen_thinking_for_id(&extra.id, Thinking::Off);
            println!(
                "{mark} {:<10} {:<15} [model: {:<20} thinking: {:<6}] {}",
                extra.id,
                harness::cut(&extra.name, 15),
                harness::cut(&model, 20),
                thinking.id(),
                extra.bin.as_deref().unwrap_or("")
            );
        }
        if harness::chosen_id().is_none() {
            println!("\nNo pick yet, so tasks run on the first one signed in. `waldo use <provider>` picks one.");
        }
        println!("Set model or thinking per provider with `waldo model <provider> <model>` and `waldo thinking <provider> <off|low|medium|high|xhigh>`.");
        return ExitCode::SUCCESS;
    };
    if let Some(agent) = Agent::parse(word) {
        if !agent.is_ready() {
            eprintln!("{}", harness::not_ready(agent));
            return ExitCode::from(1);
        }
        for extra in &args[1..] {
            if let Some(t) = Thinking::parse(extra) {
                let _ = harness::choose_thinking_for(agent, Some(t));
            } else if matches!(extra.as_str(), "reset" | "default" | "clear") {
                let _ = harness::choose_model_for(agent, None);
            } else {
                let direct = harness::api_key(agent).is_some() || !agent.has_cli();
                let resolved = agent.resolve_model(Some(extra), direct);
                let _ = harness::choose_model_for(agent, Some(&resolved));
            }
        }
        return match harness::choose(agent) {
            Ok(()) => {
                let direct = harness::api_key(agent).is_some() || !agent.has_cli();
                let model = agent.resolve_model(None, direct);
                let thinking = agent.resolve_thinking(None);
                println!(
                    "Tasks now run on {} ({}, thinking: {}), on your {}.",
                    agent.active_name(),
                    model,
                    thinking.id(),
                    agent.active_plan()
                );
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("Could not save the pick: {e}");
                ExitCode::from(1)
            }
        };
    }

    if let Some(h) = discovery::harness_by_id(word, true) {
        if !h.ready || !h.runs() {
            eprintln!(
                "{} is not ready ({}).",
                h.name,
                h.status_error.as_deref().unwrap_or("run `waldo discover --refresh`")
            );
            return ExitCode::from(1);
        }
        for extra in &args[1..] {
            if let Some(t) = Thinking::parse(extra) {
                let _ = harness::choose_thinking_for_id(&h.id, Some(t));
            } else if matches!(extra.as_str(), "reset" | "default" | "clear") {
                let _ = harness::choose_model_for_id(&h.id, None);
            } else {
                let _ = harness::choose_model_for_id(&h.id, Some(extra));
            }
        }
        return match harness::choose_id(&h.id) {
            Ok(()) => {
                println!("Tasks now run on {}.", h.name);
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("Could not save the pick: {e}");
                ExitCode::from(1)
            }
        };
    }

    eprintln!("Waldo does not run on {word}. Pick claude, gemini, opencode, codex, grok, groq, openrouter, or run `waldo discover`.");
    ExitCode::from(2)
}

/// `waldo key [PROVIDER] [KEY|--clear]`: manage Bring-Your-Own-Key API keys.
fn key_cmd(args: &[String]) -> ExitCode {
    let Some(provider) = args.first() else {
        println!("Bring Your Own Key (stored in {}, mode 0600):", harness::keys_file().display());
        for a in Agent::ALL {
            let Some(env_var) = a.key_env_vars().first() else { continue };
            let status = match harness::api_key(a) {
                Some(k) => {
                    let src = harness::key_source(a).unwrap_or_else(|| "key".into());
                    format!("{} ({src})", harness::mask_key(&k))
                }
                None => format!("none (env: {env_var}, get key: {})", a.key_url()),
            };
            println!("  {:<11} {:<15} {status}", a.id(), a.brand());
        }
        println!("\nSet a key:   waldo key <claude|gemini|openai|grok|groq|openrouter> <API_KEY>");
        println!("Clear a key: waldo key <provider> --clear");
        return ExitCode::SUCCESS;
    };
    let Some(agent) = Agent::parse(provider) else {
        eprintln!("Unknown provider {provider}. Pick claude, gemini, openai, grok, groq, or openrouter.");
        return ExitCode::from(2);
    };
    if agent.key_env_vars().is_empty() {
        eprintln!("{} manages provider authentication itself over ACP. {}", agent.name(), agent.sign_in());
        return ExitCode::from(2);
    }
    let Some(val) = args.get(1) else {
        match harness::api_key(agent) {
            Some(k) => {
                let src = harness::key_source(agent).unwrap_or_else(|| "key".into());
                println!("{}: {} ({src})", agent.brand(), harness::mask_key(&k));
            }
            None => {
                println!("{}: no API key set. Run `waldo key {} <KEY>` or get one at {}", agent.brand(), agent.id(), agent.key_url());
            }
        }
        return ExitCode::SUCCESS;
    };
    if matches!(val.as_str(), "--clear" | "clear" | "remove" | "delete" | "off" | "none") {
        match harness::clear_key(agent) {
            Ok(true) => println!("Cleared saved API key for {}.", agent.brand()),
            Ok(false) => println!("No saved API key was stored for {}.", agent.brand()),
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::from(1);
            }
        }
        return ExitCode::SUCCESS;
    }
    match harness::set_key(agent, val) {
        Ok(()) => {
            // Automatically select this provider if none was chosen or the previous choice wasn't ready.
            if harness::chosen().map(|a| !a.is_ready()).unwrap_or(true) {
                let _ = harness::choose(agent);
            }
            let model = agent.resolve_model(None, true);
            let thinking = agent.resolve_thinking(None);
            println!(
                "Saved API key for {} ({}). Tasks on {} use {model} (thinking: {}) via direct in-process API.",
                agent.brand(),
                harness::mask_key(val),
                agent.id(),
                thinking.id()
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(1)
        }
    }
}

/// `waldo budget [MONTH] [--job N]`: what Waldo has spent on Google this
/// month, and the limits he stops at, in US dollars.
fn budget_cmd(args: &[String]) -> ExitCode {
    let money = |w: Option<&String>| w.and_then(|w| w.trim_start_matches("US").trim_start_matches('$').parse::<f64>().ok()).filter(|n| n.is_finite() && *n >= 0.0);
    let (mut month, mut job) = (None, None);
    let mut i = 0;
    while i < args.len() {
        let (slot, at) = match args[i].as_str() {
            "--month" => (&mut month, i + 1),
            "--job" => (&mut job, i + 1),
            _ => (&mut month, i),
        };
        *slot = money(args.get(at));
        if slot.is_none() {
            eprintln!("usage: waldo budget [MONTH] [--job N], in US dollars");
            return ExitCode::from(2);
        }
        i = at + 1;
    }
    let s = if month.is_some() || job.is_some() { spend::set_limits(month, job) } else { spend::load() };
    println!("Spent on Google:   {}, by Waldo's own count", s.line());
    println!("Month limit:       {}. Waldo makes no more Google calls after it.", spend::dollars(s.month_limit));
    if s.job_limit > 0.0 {
        println!("Job limit:         {}. A job that reaches it asks you before it goes on.", spend::dollars(s.job_limit));
    } else {
        println!("Job limit:         none");
    }
    println!("\nThese are estimates from Google's list prices. For a hard stop, set a spend cap on your own Google project, in Google AI Studio.");
    ExitCode::SUCCESS
}

/// `waldo model [PROVIDER] [MODEL|reset]`: view or set the model per provider.
fn model_cmd(args: &[String]) -> ExitCode {
    let Some(first) = args.first() else {
        for a in Agent::ALL {
            print_provider_models(a);
            println!();
        }
        println!("Set a model:  waldo model <provider> <model>  (or `waldo model <model>` for the active provider)");
        println!("Reset model:  waldo model <provider> reset");
        return ExitCode::SUCCESS;
    };
    if Agent::parse(first).is_none() {
        if let Some(h) = discovery::harness_by_id(first, false) {
            let Some(second) = args.get(1) else {
                let current = harness::chosen_model_for_id(&h.id).or(h.current_model.clone()).unwrap_or_default();
                println!("{} (ACP) · active model: {current}", h.name);
                for m in h.picker_models() {
                    let mark = if m.id.eq_ignore_ascii_case(&current) { "*" } else { " " };
                    println!("  {mark} {:<44} {:<24} [thinking: {}]", m.id, harness::cut(&m.label, 24), format_thinking_cap(&m.thinking));
                }
                return ExitCode::SUCCESS;
            };
            let next = if matches!(second.as_str(), "reset" | "clear" | "default" | "auto") { None } else { Some(second.as_str()) };
            if let Err(e) = harness::choose_model_for_id(&h.id, next) {
                eprintln!("{e}");
                return ExitCode::from(1);
            }
            println!("{} model updated.", h.name);
            return ExitCode::SUCCESS;
        }
    }
    let (agent, model_arg, extra_thinking) = if let Some(a) = Agent::parse(first) {
        let Some(second) = args.get(1) else {
            print_provider_models(a);
            return ExitCode::SUCCESS;
        };
        (a, second.as_str(), args.get(2).and_then(|w| Thinking::parse(w)))
    } else {
        (active_or_default_agent(), first.as_str(), args.get(1).and_then(|w| Thinking::parse(w)))
    };

    if matches!(model_arg, "reset" | "clear" | "default" | "auto") {
        if let Err(e) = harness::choose_model_for(agent, None) {
            eprintln!("{e}");
            return ExitCode::from(1);
        }
        let direct = harness::api_key(agent).is_some() || !agent.has_cli();
        let def = harness::dynamic_default_model(agent, direct);
        println!("Reset {} model to default ({def}).", agent.brand());
        return ExitCode::SUCCESS;
    }

    let direct = harness::api_key(agent).is_some() || !agent.has_cli();
    let resolved = agent.resolve_model(Some(model_arg), direct);
    if let Err(e) = harness::choose_model_for(agent, Some(&resolved)) {
        eprintln!("{e}");
        return ExitCode::from(1);
    }
    if let Some(t) = extra_thinking {
        let _ = harness::choose_thinking_for(agent, Some(t));
    }
    let thinking = agent.resolve_thinking(None);
    println!(
        "{} model set to {} ({resolved}, thinking: {}).",
        agent.brand(),
        harness::model_label(agent, &resolved),
        thinking.id()
    );
    ExitCode::SUCCESS
}

/// `waldo thinking [PROVIDER] [off|low|medium|high|xhigh|reset]`: view or set thinking effort per provider.
fn thinking_cmd(args: &[String]) -> ExitCode {
    let Some(first) = args.first() else {
        println!("Thinking effort by provider (off, low, medium, high, xhigh):");
        for a in Agent::ALL {
            let direct = harness::api_key(a).is_some() || !a.has_cli();
            let model = a.resolve_model(None, direct);
            let t = a.resolve_thinking(None);
            let levels = harness::thinking_levels_for(a, &model, direct);
            let supported = if levels.is_empty() { "none".into() } else { levels.join("/") };
            println!(
                "  {:<11} {:<15} thinking: {:<8} [supported: {:<22}] (model: {})",
                a.id(),
                a.brand(),
                t.label(),
                supported,
                harness::model_label(a, &model)
            );
        }
        println!("\nSet thinking: waldo thinking <provider> <off|low|medium|high|xhigh>");
        return ExitCode::SUCCESS;
    };
    if Agent::parse(first).is_none() {
        if let Some(h) = discovery::harness_by_id(first, false) {
            let Some(second) = args.get(1) else {
                let t = harness::chosen_thinking_for_id(&h.id, Thinking::Off);
                println!("{} thinking: {}", h.name, t.label());
                return ExitCode::SUCCESS;
            };
            let next = if matches!(second.as_str(), "reset" | "clear" | "default" | "auto") {
                None
            } else {
                match Thinking::parse(second) {
                    Some(t) => Some(t),
                    None => {
                        eprintln!("Unknown thinking level {second}. Pick off, low, medium, high, or xhigh.");
                        return ExitCode::from(2);
                    }
                }
            };
            if let Err(e) = harness::choose_thinking_for_id(&h.id, next) {
                eprintln!("{e}");
                return ExitCode::from(1);
            }
            println!("{} thinking updated.", h.name);
            return ExitCode::SUCCESS;
        }
    }
    let (agent, level_word) = if let Some(a) = Agent::parse(first) {
        let Some(second) = args.get(1) else {
            let direct = harness::api_key(a).is_some() || !a.has_cli();
            let model = a.resolve_model(None, direct);
            let t = a.resolve_thinking(None);
            let levels = harness::thinking_levels_for(a, &model, direct);
            let supported = if levels.is_empty() { "none".into() } else { levels.join("/") };
            println!("{} thinking: {} (default: {}, supported on {model}: {supported})", a.brand(), t.label(), a.default_thinking().label());
            return ExitCode::SUCCESS;
        };
        (a, second.as_str())
    } else {
        (active_or_default_agent(), first.as_str())
    };

    if matches!(level_word, "reset" | "clear" | "default" | "auto") {
        if let Err(e) = harness::choose_thinking_for(agent, None) {
            eprintln!("{e}");
            return ExitCode::from(1);
        }
        let def = agent.default_thinking();
        println!("Reset {} thinking to default ({}).", agent.brand(), def.label());
        return ExitCode::SUCCESS;
    }

    let Some(thinking) = Thinking::parse(level_word) else {
        eprintln!("Unknown thinking level {level_word}. Pick off, low, medium, high, or xhigh.");
        return ExitCode::from(2);
    };
    if let Err(e) = harness::choose_thinking_for(agent, Some(thinking)) {
        eprintln!("{e}");
        return ExitCode::from(1);
    }
    println!("{} thinking set to {}.", agent.brand(), thinking.label());
    ExitCode::SUCCESS
}

fn grant() {
    let ax_ok = ax::request_trust();
    let screen_ok = screen::can_capture() || screen::request_capture();
    println!("Accessibility:     {}", yes_no(ax_ok));
    println!("Screen Recording:  {}", yes_no(screen_ok));
    ensure_panel();
    ensure_overlay();
    let open = |pane: &str| {
        let url = format!("x-apple.systempreferences:com.apple.preference.security?{pane}");
        let _ = std::process::Command::new("/usr/bin/open").arg(url).status();
    };
    if !ax_ok {
        open("Privacy_Accessibility");
    }
    if !screen_ok {
        open("Privacy_ScreenCapture");
    }
    if ax_ok && screen_ok {
        println!("Nothing to do.");
    } else {
        println!("Turn on the app that runs waldo in the pane that opened, then run this again.");
        println!("macOS gives the grant to the app that started the process: your terminal, or the bar app.");
    }
}

fn call(args: &[String]) -> ExitCode {
    let Some(tool) = args.first() else {
        eprintln!("usage: waldo call TOOL [JSON] [--image PATH]");
        return ExitCode::from(2);
    };
    let mut json_arg: Option<&str> = None;
    let mut image_path: Option<&str> = None;
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--image" {
            image_path = args.get(i + 1).map(String::as_str);
            i += 2;
        } else {
            json_arg = Some(&args[i]);
            i += 1;
        }
    }
    let parsed: Value = match json_arg {
        None => json!({}),
        Some(text) => match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("the arguments are not JSON: {e}");
                return ExitCode::from(2);
            }
        },
    };
    let out = Executor::new().call(tool, &parsed);
    println!("{}", out.text.trim_end());
    if let (Some(jpeg), Some(path)) = (&out.image, image_path) {
        match std::fs::write(path, jpeg) {
            Ok(()) => println!("screenshot: {path}"),
            Err(e) => eprintln!("could not write {path}: {e}"),
        }
    }
    if out.is_error {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn log(count: usize) {
    let text = std::fs::read_to_string(state::audit_path()).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    for line in &lines[lines.len().saturating_sub(count)..] {
        println!("{line}");
    }
}

fn bypass_cmd(args: &[String]) -> ExitCode {
    let mode = match args.first().map(|s| s.trim().to_lowercase()).as_deref() {
        None => {
            if state::bypassed() {
                println!("Bypass permissions: ON. Hard stops (money, sending, passwords, destructive) do not ask first. `waldo bypass off` turns them back on.");
            } else {
                println!("Bypass permissions: off. Hard stops ask first. `waldo bypass on` skips them.");
            }
            return ExitCode::SUCCESS;
        }
        Some("on" | "true" | "1" | "yes") => true,
        Some("off" | "false" | "0" | "no") => false,
        Some("toggle") => !state::bypassed(),
        Some(_) => {
            eprintln!("usage: waldo bypass [on|off]");
            return ExitCode::from(2);
        }
    };
    if mode {
        state::set_bypass(true, "waldo bypass on");
        println!("Bypass permissions: ON. Waldo will not ask before money, sending, passwords, or destructive acts. Esc still pauses him, and Stop still stops him.");
    } else {
        state::set_bypass(false, "waldo bypass off");
        println!("Bypass permissions: off. Waldo asks before money, sending, passwords, and destructive acts.");
    }
    ExitCode::SUCCESS
}

fn exhaust_cmd(args: &[String]) -> ExitCode {
    match args.first().map(|s| s.trim().to_lowercase()).as_deref() {
        None | Some("status") => {
            let ex = exhaust::Exhaust::load();
            if exhaust::enabled() {
                println!(
                    "Exhaust: ON ({} verified controls, {} field rules in {}).",
                    ex.total_controls(),
                    ex.total_fields(),
                    exhaust::path().display()
                );
            } else {
                println!("Exhaust: off. `waldo exhaust on` turns it back on.");
            }
            for (scope, ctrls) in &ex.controls {
                let mut pairs: Vec<(&String, &u32)> = ctrls.iter().collect();
                pairs.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
                let summary: Vec<String> = pairs
                    .into_iter()
                    .take(8)
                    .map(|(k, v)| format!("{k} ({v}x)"))
                    .collect();
                if !summary.is_empty() {
                    println!("  [{scope}] -> {}", summary.join(", "));
                }
            }
            ExitCode::SUCCESS
        }
        Some("--json" | "json") => {
            let ex = exhaust::Exhaust::load();
            println!("{}", serde_json::to_string_pretty(&ex).unwrap_or_default());
            ExitCode::SUCCESS
        }
        Some("on" | "true" | "1" | "yes") => {
            exhaust::set_enabled(true, "waldo exhaust on");
            println!("Exhaust: ON. Waldo ranks verified controls first in `see` and remembers field physics across sessions.");
            ExitCode::SUCCESS
        }
        Some("off" | "false" | "0" | "no") => {
            exhaust::set_enabled(false, "waldo exhaust off");
            println!("Exhaust: off. Waldo will not rank or record learned controls and field rules.");
            ExitCode::SUCCESS
        }
        Some("toggle") => {
            let next = !exhaust::enabled();
            exhaust::set_enabled(next, "waldo exhaust toggle");
            println!("Exhaust: {}.", if next { "ON" } else { "off" });
            ExitCode::SUCCESS
        }
        Some("clear" | "reset") => {
            if exhaust::clear() {
                println!("Exhaust cleared. Removed {}.", exhaust::path().display());
            } else {
                println!("Exhaust was already empty.");
            }
            ExitCode::SUCCESS
        }
        Some("backfill") => {
            let mut ex = exhaust::Exhaust::load();
            let count = ex.backfill_from_audit();
            println!(
                "Backfilled {count} verified actions from audit.jsonl ({} controls, {} field rules now in {}).",
                ex.total_controls(),
                ex.total_fields(),
                exhaust::path().display()
            );
            ExitCode::SUCCESS
        }
        Some(_) => {
            eprintln!("usage: waldo exhaust [status|on|off|clear|backfill|--json]");
            ExitCode::from(2)
        }
    }
}

/// The gate panel: the one that came with Waldo, or build it now from the
/// source inside this binary. An install from crates.io has no panel until
/// this runs.
fn ensure_panel() {
    if let Some(path) = panel::find() {
        println!("Gate panel:        {}", path.display());
        return;
    }
    let dest = panel::built_path();
    println!("Gate panel:        building it with swiftc. This takes a few seconds.");
    match panel::build(&dest) {
        Ok(()) => println!("Gate panel:        built at {}", dest.display()),
        Err(e) => {
            println!("Gate panel:        NOT built. {e}");
            println!("Until it is, a hard stop shows a plain system alert instead of the panel.");
        }
    }
}

/// The overlay helper for this version of Waldo: build it now if needed,
/// and clear out the ones older versions built.
fn ensure_overlay() {
    if !overlay::settings().show {
        println!("Overlay:           off (WALDO_OVERLAY)");
        return;
    }
    let removed = overlay::prune();
    if removed > 0 {
        println!("Overlay:           removed {removed} built by older versions");
    }
    if let Some(path) = overlay::find() {
        println!("Overlay:           {}", path.display());
        return;
    }
    let dest = overlay::built_path();
    println!("Overlay:           building it with swiftc. This takes a few seconds.");
    match overlay::build(&dest) {
        Ok(()) => println!("Overlay:           built at {}", dest.display()),
        Err(e) => {
            println!("Overlay:           NOT built. {e}");
            println!("Until it is, Waldo works without showing himself or holding the mouse and keyboard.");
        }
    }
}

pub fn run(args: &[String]) -> ExitCode {
    if let Some(code) = crate::library_cli::dispatch(args) {
        return code;
    }
    match args.first().map(String::as_str) {
        Some("status") => {
            let as_json = args[1..].iter().any(|a| a == "--json");
            let refresh = args[1..].iter().any(|a| matches!(a.as_str(), "--refresh" | "-r"));
            let cached_only = args[1..].iter().any(|a| a == "--cached");
            if as_json {
                status_json(refresh, cached_only);
            } else {
                if refresh {
                    let _ = discovery::discover(true);
                }
                status();
            }
            ExitCode::SUCCESS
        }
        Some("discover") => discover_cmd(&args[1..]),
        Some("grant") => {
            grant();
            ExitCode::SUCCESS
        }
        Some("stop") => {
            let reason = if args.len() > 1 { args[1..].join(" ") } else { "waldo stop".to_string() };
            state::stop(&reason);
            println!("Stopped. A task running from Waldo ends now, and every tool refuses until `waldo play`.");
            ExitCode::SUCCESS
        }
        Some("pause") => {
            let reason = if args.len() > 1 { args[1..].join(" ") } else { "waldo pause".to_string() };
            if state::pause(&reason) {
                println!("Paused. Waldo's tool calls wait until you press play or run `waldo play`.");
            } else {
                println!("Waldo is stopped, which is more than paused. `waldo play` starts him again.");
            }
            ExitCode::SUCCESS
        }
        Some("resume") | Some("play") => {
            if state::resume() {
                println!("Playing. Waldo carries on.");
            } else {
                println!("Waldo was not paused or stopped.");
            }
            ExitCode::SUCCESS
        }
        Some("call") => call(&args[1..]),
        Some("serve") => waldo_mcp::body::serve(),
        Some("connect") => waldo_mcp::body::connect(&args[1..]),
        Some("do") => crate::doit::run(&args[1..]),
        Some("loop") => crate::doit::run_loop(&args[1..]),
        Some("use") => use_agent(&args[1..]),
        Some("key") | Some("keys") => key_cmd(&args[1..]),
        Some("budget") | Some("spend") => budget_cmd(&args[1..]),
        Some("model") | Some("models") => model_cmd(&args[1..]),
        Some("thinking") | Some("think") | Some("effort") => thinking_cmd(&args[1..]),
        Some("bypass") => bypass_cmd(&args[1..]),
        Some("exhaust") => exhaust_cmd(&args[1..]),
        Some("listen") => crate::doit::listen(&args[1..]),
        Some("policy") => match Policy::load() {
            Ok(p) => {
                println!("{}", serde_json::to_string_pretty(&p).unwrap_or_default());
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("{e}");
                ExitCode::from(1)
            }
        },
        Some("windows") => {
            for w in screen::windows() {
                println!("{}\t{}\t{}\t{}x{} at {},{}", w.id, w.app, w.title, w.frame.w, w.frame.h, w.frame.x, w.frame.y);
            }
            ExitCode::SUCCESS
        }
        Some("log") => {
            log(args.get(1).and_then(|n| n.parse().ok()).unwrap_or(20));
            ExitCode::SUCCESS
        }
        _ => {
            println!("{}", crate::HELP);
            ExitCode::SUCCESS
        }
    }
}
