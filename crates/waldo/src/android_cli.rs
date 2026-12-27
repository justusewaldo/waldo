//! Command-line runner for Android / non-macOS targets when driving the
//! native `Waldo.apk` AccessibilityService bridge (`127.0.0.1:17420`).

use serde_json::{json, Value};
use std::process::ExitCode;
use std::time::Duration;
use waldo_runtime::exec::Executor;
use waldo_runtime::harness::{self, Agent, Ev, Thinking};
use waldo_runtime::{android, direct, exhaust, state};

pub fn run(args: &[String], help: &str) -> ExitCode {
    if !android::env_enabled() {
        if args.is_empty() {
            println!("{help}\n\n{}", waldo_runtime::MACOS_ONLY);
            return ExitCode::SUCCESS;
        }
        eprintln!("{}", waldo_runtime::MACOS_ONLY);
        return ExitCode::from(1);
    }

    let Some(cmd) = args.first().map(String::as_str) else {
        println!("{help}");
        return ExitCode::SUCCESS;
    };
    let rest = &args[1..];

    match cmd {
        "help" | "-h" | "--help" => {
            println!("{help}");
            ExitCode::SUCCESS
        }
        "status" => {
            let addr = android::bridge_addr();
            match android::rpc_call(&json!({"cmd": "status"}), Duration::from_secs(3)) {
                Ok(resp) => {
                    println!("Platform:          Android ({addr})");
                    println!(
                        "Accessibility:     {}",
                        if resp["accessibility"].as_bool().unwrap_or(false) { "granted" } else { "NOT granted" }
                    );
                    println!(
                        "Overlay HUD:       {}",
                        if resp["overlay"].as_bool().unwrap_or(false) { "active on screen" } else { "hidden" }
                    );
                    println!(
                        "Display:           {}x{}",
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
                    println!("Platform:          Android ({addr})");
                    println!("Bridge status:     OFFLINE ({e})");
                }
            }
            println!("Stop switch:       {}", if state::stopped() { "ON" } else { "off" });
            println!("Paused:            {}", if state::paused() { "yes" } else { "no" });
            println!("Bypass mode:       {}", if state::bypassed() { "ON" } else { "off" });
            println!("Exhaust:           {}", if exhaust::enabled() { "ON" } else { "off" });
            println!("State folder:      {}", state::dir().display());
            ExitCode::SUCCESS
        }
        "call" => {
            let Some(tool) = rest.first().map(String::as_str) else {
                eprintln!("usage: waldo call TOOL [JSON] [--image PATH]");
                return ExitCode::from(2);
            };
            let mut json_arg = Value::Object(Default::default());
            let mut img_path: Option<String> = None;
            let mut i = 1;
            while i < rest.len() {
                if rest[i] == "--image" {
                    img_path = rest.get(i + 1).cloned();
                    i += 2;
                } else if let Ok(v) = serde_json::from_str::<Value>(&rest[i]) {
                    json_arg = v;
                    i += 1;
                } else {
                    i += 1;
                }
            }
            let mut ex = Executor::new();
            let out = ex.call(tool, &json_arg);
            println!("{}", out.text.trim_end());
            if let (Some(path), Some(bytes)) = (img_path, out.image) {
                if let Err(e) = std::fs::write(&path, bytes) {
                    eprintln!("Could not write image to {path}: {e}");
                }
            }
            if out.is_error { ExitCode::from(1) } else { ExitCode::SUCCESS }
        }
        "stop" => {
            state::stop();
            let _ = android::rpc_call(&json!({"cmd": "stop"}), Duration::from_secs(2));
            println!("Stopped.");
            ExitCode::SUCCESS
        }
        "resume" | "play" => {
            state::play();
            let _ = android::rpc_call(&json!({"cmd": "resume"}), Duration::from_secs(2));
            println!("Resumed.");
            ExitCode::SUCCESS
        }
        "pause" => {
            state::pause();
            let _ = android::rpc_call(&json!({"cmd": "pause"}), Duration::from_secs(2));
            println!("Paused.");
            ExitCode::SUCCESS
        }
        "bypass" => {
            match rest.first().map(|s| s.as_str()) {
                Some("on") | Some("1") | Some("true") => {
                    state::set_bypass(true);
                    let _ = android::rpc_call(&json!({"cmd": "bypass", "on": true}), Duration::from_secs(2));
                    println!("Bypass permissions: ON.");
                }
                Some("off") | Some("0") | Some("false") => {
                    state::set_bypass(false);
                    let _ = android::rpc_call(&json!({"cmd": "bypass", "on": false}), Duration::from_secs(2));
                    println!("Bypass permissions: off.");
                }
                _ => {
                    println!("Bypass permissions: {}", if state::bypassed() { "ON" } else { "off" });
                }
            }
            ExitCode::SUCCESS
        }
        "exhaust" => {
            match rest.first().map(|s| s.as_str()) {
                Some("on") => drop(exhaust::set_enabled(true)),
                Some("off") => drop(exhaust::set_enabled(false)),
                _ => {}
            }
            println!("Exhaust: {}.", if exhaust::enabled() { "ON" } else { "off" });
            ExitCode::SUCCESS
        }
        "key" => {
            if rest.len() >= 2 {
                if let Some(agent) = Agent::parse(&rest[0]) {
                    if rest[1] == "--clear" {
                        let _ = harness::clear_key(agent);
                        println!("Cleared key for {}.", agent.brand());
                    } else {
                        if let Err(e) = harness::set_key(agent, &rest[1]) {
                            eprintln!("{e}");
                            return ExitCode::from(1);
                        }
                        let _ = android::rpc_call(
                            &json!({"cmd": "set_key", "provider": agent.id(), "key": rest[1]}),
                            Duration::from_secs(2),
                        );
                        println!("Saved API key for {}.", agent.brand());
                    }
                    return ExitCode::SUCCESS;
                }
            }
            eprintln!("usage: waldo key <claude|gemini|openai|grok|groq|openrouter> <KEY|--clear>");
            ExitCode::from(2)
        }
        "use" => {
            if let Some(word) = rest.first() {
                if let Some(agent) = Agent::parse(word) {
                    let _ = harness::choose(agent);
                    if let Some(m) = rest.get(1) {
                        let _ = harness::choose_model_for(agent, Some(m));
                    }
                    if let Some(t) = rest.get(2).and_then(|w| Thinking::parse(w)) {
                        let _ = harness::choose_thinking_for(agent, Some(t));
                    }
                    println!("Using {}.", agent.brand());
                    return ExitCode::SUCCESS;
                }
            }
            eprintln!("usage: waldo use <claude|gemini|openai|grok|groq|openrouter> [MODEL] [THINKING]");
            ExitCode::from(2)
        }
        "do" => {
            let task = rest.join(" ");
            if task.trim().is_empty() {
                let _ = android::rpc_call(&json!({"cmd": "show_box"}), Duration::from_secs(2));
                println!("Opened Waldo command bar on tablet screen.");
                return ExitCode::SUCCESS;
            }
            state::play();
            // Prefer direct in-process API if key is configured locally, otherwise ask the APK runner
            if let Ok((agent, _)) = harness::resolve(None) {
                if let Some(key) = harness::api_key(agent) {
                    let model = agent.resolve_model(None, true);
                    let thinking = agent.resolve_thinking(None);
                    let mut final_err = false;
                    direct::run(agent, &key, &model, thinking, &task, &[], &mut |ev: Ev| match ev {
                        Ev::Say(t) => {
                            println!("{t}");
                            let _ = android::rpc_call(&json!({"cmd": "hud_say", "text": t}), Duration::from_millis(400));
                        }
                        Ev::Tool(line) => {
                            println!("  · {}", line.shown);
                            let _ = android::rpc_call(&json!({"cmd": "hud_step", "text": line.shown}), Duration::from_millis(400));
                        }
                        Ev::ToolError(t) => eprintln!("  ! {t}"),
                        Ev::Report(_) => {}
                        Ev::Done { ok, note, .. } => {
                            println!("{note}");
                            if !ok {
                                final_err = true;
                            }
                        }
                        _ => {}
                    });
                    return if final_err { ExitCode::from(1) } else { ExitCode::SUCCESS };
                }
            }
            // Delegate task to native Waldo.apk agent runner
            match android::rpc_call(&json!({"cmd": "run_task", "task": task}), Duration::from_secs(180)) {
                Ok(resp) => {
                    if let Some(ans) = resp["answer"].as_str() {
                        println!("{ans}");
                    }
                    if resp["ok"].as_bool().unwrap_or(true) {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(1)
                    }
                }
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::from(1)
                }
            }
        }
        _ => {
            eprintln!("Unknown command '{cmd}'. Run `waldo --help`.");
            ExitCode::from(2)
        }
    }
}
