//! The command line on Linux: native desktop automation plus Android bridge support.

use serde_json::{json, Value};
use std::process::ExitCode;
use waldo_runtime::discovery;
use waldo_runtime::exec::Executor;
use waldo_runtime::gate::Policy;
use waldo_runtime::harness::{self, Agent, Thinking};
use waldo_runtime::linux_desktop::DesktopClient;
use waldo_runtime::{android, env, exhaust, input, overlay, session, state};

fn yes_no(v: bool) -> &'static str {
    if v { "ok" } else { "unavailable" }
}

fn status() {
    println!("Platform:          Linux ({})", std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".into()));
    match DesktopClient::start() {
        Ok(mut d) => {
            let atspi = d.ping().unwrap_or(false);
            println!("Accessibility:     {} (AT-SPI2)", yes_no(atspi));
            println!("Input injection:   {} (/dev/uinput)", yes_no(input::can_post()));
            if let Ok(displays) = d.displays() {
                for disp in displays {
                    println!(
                        "Display {}:         {}x{} logical ({}x{} px, {:.2}x) [{}]",
                        disp.index, disp.bounds.w, disp.bounds.h, disp.phys_w, disp.phys_h, disp.native, disp.name
                    );
                }
            }
            if let Ok((_, front)) = d.apps() {
                match front {
                    Some(a) => println!("In front:          {} ({})", a.name, a.bundle),
                    None => println!("In front:          unknown"),
                }
            }
        }
        Err(e) => {
            println!("Accessibility:     unavailable ({e})");
            println!("Input injection:   {} (/dev/uinput)", yes_no(input::can_post()));
        }
    }
    match Policy::load() {
        Ok(_) => println!("Gate policy:       ok"),
        Err(e) => println!("Gate policy:       BROKEN. Nothing will run. {e}"),
    }
    println!("Overlay:           {}", overlay::describe());
    if state::stopped() {
        println!("Stop switch:       ON ({})", state::stop_reason());
    } else {
        println!("Stop switch:       off");
    }
    println!("Paused:            {}", if state::paused() { "yes. `waldo play` carries on." } else { "no" });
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
            let doing = if t["state"] == "running" { format!("running on {on}") } else { "waiting".to_string() };
            println!("Task:              {doing} (process {})", t["pid"]);
        }
        None => println!("Task:              none"),
    }
    println!("State folder:      {}", state::dir().display());
    match harness::resolve(None) {
        Ok((agent, path)) => {
            let direct = harness::api_key(agent).is_some() || !agent.has_cli();
            let model = agent.resolve_model(None, direct);
            let thinking = agent.resolve_thinking(None);
            println!(
                "Tasks run on:      {}, on your {} ({})",
                agent.active_name(),
                agent.active_plan(),
                path.display()
            );
            println!(
                "Model / Thinking:  {} ({model}) · thinking {} (`waldo model`, `waldo thinking`)",
                harness::model_label(agent, &model),
                thinking.id()
            );
        }
        Err(why) => println!("Tasks run on:      nothing yet. {why}"),
    }
    let found: Vec<String> = Agent::ALL
        .iter()
        .map(|a| {
            let st = if harness::api_key(*a).is_some() {
                "key"
            } else if a.find().is_some() {
                "cli"
            } else {
                "off"
            };
            format!("{} ({st})", a.id())
        })
        .collect();
    println!("AIs:               {}. `waldo use` or `waldo key` configures one.", found.join(", "));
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
    for spec in agent.models(direct) {
        let mark = if spec.id.eq_ignore_ascii_case(&current_model) { "*" } else { " " };
        println!("  {mark} {:<44} {:<24} {}", spec.id, spec.label, spec.note);
    }
}

fn use_agent(args: &[String]) -> ExitCode {
    let Some(word) = args.first() else {
        let current = harness::resolve(None).ok().map(|(a, _)| a);
        for a in Agent::ALL {
            let mark = if Some(a) == current { "*" } else { " " };
            let direct = harness::api_key(a).is_some() || !a.has_cli();
            let model = a.resolve_model(None, direct);
            let thinking = a.resolve_thinking(None);
            let place = a.ready_source().unwrap_or_else(|| "not configured".into());
            println!(
                "{mark} {:<10} {:<15} [model: {:<22} thinking: {:<6}] {place}",
                a.id(),
                a.active_name(),
                harness::cut(&harness::model_label(a, &model), 22),
                thinking.id()
            );
        }
        return ExitCode::SUCCESS;
    };
    let Some(agent) = Agent::parse(word) else {
        eprintln!("Waldo does not run on {word}. Pick claude, gemini, codex, grok, groq, or openrouter.");
        return ExitCode::from(2);
    };
    if !agent.is_ready() {
        eprintln!("{} is not ready yet. {}", agent.brand(), agent.sign_in());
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
    match harness::choose(agent) {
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
    }
}

fn key_cmd(args: &[String]) -> ExitCode {
    let Some(provider) = args.first() else {
        println!("Bring Your Own Key (stored in {}, mode 0600):", harness::keys_file().display());
        for a in Agent::ALL {
            let Some(env_var) = a.key_env_vars().first() else { continue };
            let st = match harness::api_key(a) {
                Some(k) => format!("{} ({})", harness::mask_key(&k), harness::key_source(a).unwrap_or_else(|| "key".into())),
                None => format!("none (env: {env_var}, get key: {})", a.key_url()),
            };
            println!("  {:<11} {:<15} {st}", a.id(), a.brand());
        }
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
            Some(k) => println!("{}: {} ({})", agent.brand(), harness::mask_key(&k), harness::key_source(agent).unwrap_or_else(|| "key".into())),
            None => println!("{}: no API key set.", agent.brand()),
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
            let model = agent.resolve_model(None, true);
            println!("Saved API key for {} ({}). Model: {model}.", agent.brand(), harness::mask_key(val));
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(1)
        }
    }
}

fn model_cmd(args: &[String]) -> ExitCode {
    let Some(first) = args.first() else {
        for a in Agent::ALL {
            print_provider_models(a);
            println!();
        }
        return ExitCode::SUCCESS;
    };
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
        let _ = harness::choose_model_for(agent, None);
        let direct = harness::api_key(agent).is_some() || !agent.has_cli();
        println!("Reset {} model to default ({}).", agent.brand(), agent.default_model(direct));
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
    println!(
        "{} model set to {} ({resolved}, thinking: {}).",
        agent.brand(),
        harness::model_label(agent, &resolved),
        agent.resolve_thinking(None).id()
    );
    ExitCode::SUCCESS
}

fn thinking_cmd(args: &[String]) -> ExitCode {
    let Some(first) = args.first() else {
        for a in Agent::ALL {
            let direct = harness::api_key(a).is_some() || !a.has_cli();
            let model = a.resolve_model(None, direct);
            let t = a.resolve_thinking(None);
            println!("  {:<11} {:<15} thinking: {:<8} (model: {})", a.id(), a.brand(), t.label(), harness::model_label(a, &model));
        }
        return ExitCode::SUCCESS;
    };
    let (agent, level_word) = if let Some(a) = Agent::parse(first) {
        let Some(second) = args.get(1) else {
            println!("{} thinking: {}", a.brand(), a.resolve_thinking(None).label());
            return ExitCode::SUCCESS;
        };
        (a, second.as_str())
    } else {
        (active_or_default_agent(), first.as_str())
    };
    if matches!(level_word, "reset" | "clear" | "default" | "auto") {
        let _ = harness::choose_thinking_for(agent, None);
        println!("Reset {} thinking to default ({}).", agent.brand(), agent.default_thinking().label());
        return ExitCode::SUCCESS;
    }
    let Some(thinking) = Thinking::parse(level_word) else {
        eprintln!("Unknown thinking level {level_word}. Pick off, low, medium, or high.");
        return ExitCode::from(2);
    };
    if let Err(e) = harness::choose_thinking_for(agent, Some(thinking)) {
        eprintln!("{e}");
        return ExitCode::from(1);
    }
    println!("{} thinking set to {}.", agent.brand(), thinking.label());
    ExitCode::SUCCESS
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
    if out.is_error { ExitCode::from(1) } else { ExitCode::SUCCESS }
}

fn bypass_cmd(args: &[String]) -> ExitCode {
    let mode = match args.first().map(|s| s.trim().to_lowercase()).as_deref() {
        None => {
            println!("Bypass permissions: {}", if state::bypassed() { "ON" } else { "off" });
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
    state::set_bypass(mode, if mode { "waldo bypass on" } else { "waldo bypass off" });
    println!("Bypass permissions: {}.", if mode { "ON" } else { "off" });
    ExitCode::SUCCESS
}

fn exhaust_cmd(args: &[String]) -> ExitCode {
    match args.first().map(|s| s.trim().to_lowercase()).as_deref() {
        None | Some("status") => {
            let ex = exhaust::Exhaust::load();
            println!(
                "Exhaust: {} ({} verified controls, {} field rules in {}).",
                if exhaust::enabled() { "ON" } else { "off" },
                ex.total_controls(),
                ex.total_fields(),
                exhaust::path().display()
            );
            ExitCode::SUCCESS
        }
        Some("--json" | "json") => {
            println!("{}", serde_json::to_string_pretty(&exhaust::Exhaust::load()).unwrap_or_default());
            ExitCode::SUCCESS
        }
        Some("on" | "true" | "1" | "yes") => {
            exhaust::set_enabled(true, "waldo exhaust on");
            println!("Exhaust: ON.");
            ExitCode::SUCCESS
        }
        Some("off" | "false" | "0" | "no") => {
            exhaust::set_enabled(false, "waldo exhaust off");
            println!("Exhaust: off.");
            ExitCode::SUCCESS
        }
        Some("clear" | "reset") => {
            exhaust::clear();
            println!("Exhaust cleared.");
            ExitCode::SUCCESS
        }
        Some("backfill") => {
            let mut ex = exhaust::Exhaust::load();
            let count = ex.backfill_from_audit();
            println!("Backfilled {count} verified actions from audit.jsonl.");
            ExitCode::SUCCESS
        }
        Some(_) => {
            eprintln!("usage: waldo exhaust [status|on|off|clear|backfill|--json]");
            ExitCode::from(2)
        }
    }
}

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
    println!("Runtime discovery ({} harness(es)):", snap.harnesses.len());
    for h in &snap.harnesses {
        println!("  {} ({}) [{}, ready: {}]", h.id, h.name, h.interface.as_str(), h.ready);
        for m in h.picker_models().iter().take(12) {
            println!("    - {} ({})", m.id, m.label);
        }
    }
    ExitCode::SUCCESS
}

pub fn run(args: &[String], help: &str) -> ExitCode {
    if let Some(code) = crate::library_cli::dispatch(args) {
        return code;
    }
    if android::env_enabled() {
        return crate::android_cli::run(args, help);
    }
    match args.first().map(String::as_str) {
        Some("status") => {
            status();
            ExitCode::SUCCESS
        }
        Some("discover") => discover_cmd(&args[1..]),
        Some("stop") => {
            let reason = if args.len() > 1 { args[1..].join(" ") } else { "waldo stop".to_string() };
            state::stop(&reason);
            println!("Stopped. Every tool refuses until `waldo play`.");
            ExitCode::SUCCESS
        }
        Some("pause") => {
            let reason = if args.len() > 1 { args[1..].join(" ") } else { "waldo pause".to_string() };
            if state::pause(&reason) {
                println!("Paused. Tool calls wait until `waldo play`.");
            } else {
                println!("Waldo is stopped. `waldo play` starts him again.");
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
        Some("do") => crate::doit::run(&args[1..]),
        Some("loop") => crate::doit::run_loop(&args[1..]),
        Some("use") => use_agent(&args[1..]),
        Some("key") | Some("keys") => key_cmd(&args[1..]),
        Some("model") | Some("models") => model_cmd(&args[1..]),
        Some("thinking") | Some("think") | Some("effort") => thinking_cmd(&args[1..]),
        Some("bypass") => bypass_cmd(&args[1..]),
        Some("exhaust") => exhaust_cmd(&args[1..]),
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
            match DesktopClient::start().and_then(|mut d| d.apps()) {
                Ok((apps, _)) => {
                    for a in apps {
                        for w in a.windows {
                            println!(
                                "{}\t{}\t{}\t{}x{} at {},{}{}",
                                a.pid, a.name, w.title, w.frame.w, w.frame.h, w.frame.x, w.frame.y,
                                if w.active { "\t[active]" } else { "" }
                            );
                        }
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::from(1)
                }
            }
        }
        Some("log") => {
            let count = args.get(1).and_then(|n| n.parse().ok()).unwrap_or(20);
            let text = std::fs::read_to_string(state::audit_path()).unwrap_or_default();
            let lines: Vec<&str> = text.lines().collect();
            for line in &lines[lines.len().saturating_sub(count)..] {
                println!("{line}");
            }
            ExitCode::SUCCESS
        }
        _ => {
            println!("{help}");
            ExitCode::SUCCESS
        }
    }
}
