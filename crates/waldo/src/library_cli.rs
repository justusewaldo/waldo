//! Commands for steering, the stop zones, task history, saved workflows, and
//! transcripts. Waldo.app's menu runs these too.

use serde_json::json;
use std::path::Path;
use std::process::ExitCode;
use waldo_runtime::history;
use waldo_runtime::state::{self, Zone};
use waldo_runtime::{store, trace};

/// `waldo steer TEXT`: a note for the AI while it works. Its next tool
/// result carries it. A note typed after its last step starts a follow-up.
pub fn steer(args: &[String]) -> ExitCode {
    let text = args.join(" ");
    if text.trim().is_empty() {
        if state::steer_waiting() {
            println!("A steering note is waiting for the AI's next step.");
        } else {
            println!("usage: waldo steer TEXT");
        }
        return ExitCode::SUCCESS;
    }
    state::push_steer(&text, "waldo steer");
    // A steer is a request to carry on with the new direction.
    if state::paused() {
        state::play("the user steered Waldo");
    }
    println!("Steering sent. The AI reads it with its next step.");
    ExitCode::SUCCESS
}

fn on_off(word: Option<&String>) -> Result<Option<bool>, ()> {
    match word.map(|s| s.trim().to_lowercase()).as_deref() {
        None => Ok(None),
        Some("on" | "true" | "1" | "yes") => Ok(Some(true)),
        Some("off" | "false" | "0" | "no") => Ok(Some(false)),
        Some(_) => Err(()),
    }
}

fn zone_line(z: Zone) -> String {
    let on = state::zone_on(z);
    let what = match z {
        Zone::Corner => "pushing the pointer into the top-left corner stops Waldo",
        Zone::Edge => "pushing the pointer into the right edge stops Waldo",
    };
    if on {
        format!("{}: ON. While Waldo works, {what}.", z.label())
    } else {
        format!("{}: off. `waldo {} on` turns it on.", z.label(), z.id())
    }
}

/// `waldo corner [on|off]` and `waldo edge [on|off]`.
pub fn zone(z: Zone, args: &[String]) -> ExitCode {
    match on_off(args.first()) {
        Ok(None) => println!("{}", zone_line(z)),
        Ok(Some(on)) => {
            state::set_zone(z, on, &format!("waldo {} {}", z.id(), if on { "on" } else { "off" }));
            println!("{}", zone_line(z));
            if !state::zone_on(Zone::Corner) && !state::zone_on(Zone::Edge) {
                println!("Both stop zones are off. Esc, Pause, Stop, and the menu bar still stop Waldo.");
            }
        }
        Err(()) => {
            eprintln!("usage: waldo {} [on|off]", z.id());
            return ExitCode::from(2);
        }
    }
    ExitCode::SUCCESS
}

/// `waldo zones [--json]`: both stop zones.
pub fn zones(args: &[String]) -> ExitCode {
    if args.first().map(String::as_str) == Some("--json") {
        println!("{}", json!({ "corner": state::zone_on(Zone::Corner), "edge": state::zone_on(Zone::Edge) }));
    } else {
        println!("{}", zone_line(Zone::Corner));
        println!("{}", zone_line(Zone::Edge));
    }
    ExitCode::SUCCESS
}

fn when(secs: u64) -> String {
    state::format_utc(secs).replace('T', " ").trim_end_matches('Z').to_string() + " UTC"
}

/// `waldo history [N] [--json]`, `waldo history show ID`, `waldo history export ID [PATH]`.
pub fn history_cmd(args: &[String]) -> ExitCode {
    match args.first().map(String::as_str) {
        Some("show") => {
            let Some(e) = args.get(1).and_then(|id| history::find(id)) else {
                eprintln!("No task by that id. `waldo history` lists them.");
                return ExitCode::from(1);
            };
            print!("{}", history::transcript(&e));
            ExitCode::SUCCESS
        }
        Some("export") => transcript(&args[1..]),
        _ => {
            let json_out = args.iter().any(|a| a == "--json");
            let n = args.iter().find_map(|a| a.parse::<usize>().ok()).unwrap_or(20);
            if json_out {
                println!("{}", history::library(n));
                return ExitCode::SUCCESS;
            }
            let list = history::recent(n);
            if list.is_empty() {
                println!("No tasks yet. Every task Waldo runs from his box or `waldo do` lands here.");
                return ExitCode::SUCCESS;
            }
            for e in list {
                let mark = if e.stopped { "stopped" } else if e.ok { "done" } else { "failed" };
                let steered = if e.steers.is_empty() { String::new() } else { format!(", steered {}x", e.steers.len()) };
                println!("{}  {}  [{mark}{steered}]  {}", e.id, when(e.started), waldo_runtime::harness::cut(&e.task, 80));
            }
            println!("\n`waldo history show ID` prints one. `waldo transcript ID` saves it as Markdown.");
            ExitCode::SUCCESS
        }
    }
}

/// `waldo transcript [ID|last] [PATH]`: one task as Markdown.
pub fn transcript(args: &[String]) -> ExitCode {
    let id = args.first().map(String::as_str).unwrap_or("last");
    let Some(e) = history::find(id) else {
        eprintln!("No task by that id. `waldo history` lists them.");
        return ExitCode::from(1);
    };
    match history::export(&e, args.get(1).map(Path::new)) {
        Ok(p) => {
            println!("{}", p.display());
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::from(1)
        }
    }
}

/// `waldo workflow [list|save NAME -- TASK|run NAME|delete NAME]`.
pub fn workflow_cmd(args: &[String]) -> ExitCode {
    match args.first().map(String::as_str) {
        None | Some("list") | Some("--json") => {
            let list = history::workflows();
            if args.iter().any(|a| a == "--json") {
                println!("{}", serde_json::to_string(&list).unwrap_or_else(|_| "[]".into()));
                return ExitCode::SUCCESS;
            }
            if list.is_empty() {
                println!("No saved workflows. Save one with `waldo workflow save NAME -- TASK`, or from Waldo's box.");
            }
            for w in list {
                let runs = if w.runs == 1 { "1 run".to_string() } else { format!("{} runs", w.runs) };
                println!("{:<28} {:<8} {}", waldo_runtime::harness::cut(&w.name, 28), runs, waldo_runtime::harness::cut(&w.task, 90));
            }
            ExitCode::SUCCESS
        }
        Some("save") => {
            let rest = &args[1..];
            let (name, task) = match rest.iter().position(|a| a == "--") {
                Some(i) => (rest[..i].join(" "), rest[i + 1..].join(" ")),
                None if rest.len() >= 2 => (rest[0].clone(), rest[1..].join(" ")),
                None => {
                    // No task given: save the last task in the history.
                    let name = rest.join(" ");
                    match history::find("last") {
                        Some(e) => (name, e.task),
                        None => {
                            eprintln!("usage: waldo workflow save NAME -- TASK");
                            return ExitCode::from(2);
                        }
                    }
                }
            };
            match history::save_workflow(&name, &task) {
                Ok(w) => {
                    println!("Saved \"{}\": {}", w.name, w.task);
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::from(1)
                }
            }
        }
        Some("delete" | "remove" | "rm") => {
            let name = args[1..].join(" ");
            match history::delete_workflow(&name) {
                Ok(true) => {
                    println!("Removed \"{}\".", name.trim());
                    ExitCode::SUCCESS
                }
                Ok(false) => {
                    eprintln!("No workflow named \"{}\".", name.trim());
                    ExitCode::from(1)
                }
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::from(1)
                }
            }
        }
        Some("run") => {
            let rest = &args[1..];
            let in_box = rest.iter().any(|a| a == "--box");
            let name: Vec<&str> = rest.iter().filter(|a| *a != "--box").map(String::as_str).collect();
            let Some(w) = history::find_workflow(&name.join(" ")) else {
                eprintln!("No workflow by that name. `waldo workflow` lists them.");
                return ExitCode::from(1);
            };
            let mut task_args: Vec<String> = Vec::new();
            if in_box {
                task_args.push("--box".into());
            }
            task_args.push(w.task);
            crate::doit::run(&task_args)
        }
        Some(_) => {
            eprintln!("usage: waldo workflow [list|save NAME -- TASK|run NAME [--box]|delete NAME]");
            ExitCode::from(2)
        }
    }
}

fn mb(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 1024.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else {
        format!("{mb:.1} MB")
    }
}

fn tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned()
}

/// `waldo traces [N|on|off|status|show ID|path [ID]|export [--since DAY] [OUT]|prune --days N]`.
pub fn traces_cmd(args: &[String]) -> ExitCode {
    match args.first().map(String::as_str) {
        Some("on") => {
            trace::set_enabled(true, "waldo traces on");
            println!("Traces: ON. Every run is recorded in full, with its screenshots, in {}. `waldo traces off` stops it.", trace::root().display());
            ExitCode::SUCCESS
        }
        Some("off") => {
            trace::set_enabled(false, "waldo traces off");
            println!("Traces: off. Waldo keeps no screenshots and no full records. Each run keeps its task, steps, answer, and usage.");
            println!("What was recorded before stays. `waldo traces prune --days 0` removes it.");
            ExitCode::SUCCESS
        }
        Some("status") => {
            let state = if trace::enabled() { "ON" } else { "off" };
            println!(
                "Traces: {state}. {} runs in {} sessions, {} in {}.",
                trace::ids().len(),
                store::session_ids().len(),
                mb(trace::total_bytes()),
                trace::root().display()
            );
            ExitCode::SUCCESS
        }
        Some("path") => match args.get(1) {
            Some(id) => match trace::dir_for(id) {
                Some(dir) => {
                    println!("{}", dir.display());
                    ExitCode::SUCCESS
                }
                None => {
                    eprintln!("No run by that id. `waldo traces` lists them.");
                    ExitCode::from(1)
                }
            },
            None => {
                println!("{}", trace::root().display());
                ExitCode::SUCCESS
            }
        },
        Some("show") => {
            let id = match args.get(1).map(String::as_str) {
                Some("last") | None => trace::ids().into_iter().next(),
                Some(id) => Some(id.to_string()),
            };
            match id.and_then(|id| trace::summary_of(&id)) {
                Some(s) => {
                    println!("{}", serde_json::to_string_pretty(&s).unwrap_or_default());
                    ExitCode::SUCCESS
                }
                None => {
                    eprintln!("No trace by that id. `waldo traces` lists them.");
                    ExitCode::from(1)
                }
            }
        }
        Some("export") => {
            let rest = &args[1..];
            let since = flag_value(rest, "--since");
            let out = rest
                .iter()
                .enumerate()
                .find(|(i, a)| !a.starts_with("--") && (*i == 0 || rest[i - 1] != "--since"))
                .map(|(_, a)| std::path::PathBuf::from(a))
                .unwrap_or_else(|| store::exports_dir().join(format!("traces-{}.jsonl", trace::compact(state::unix_seconds()))));
            match trace::export(since.as_deref(), &out) {
                Ok(n) => {
                    println!("Exported {n} traces to {}", out.display());
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::from(1)
                }
            }
        }
        Some("prune") => {
            let Some(days) = flag_value(args, "--days").and_then(|d| d.parse::<u64>().ok()) else {
                eprintln!("usage: waldo traces prune --days N");
                return ExitCode::from(2);
            };
            let n = trace::prune_older_than(days);
            println!("Removed {n} traces older than {days} days.");
            ExitCode::SUCCESS
        }
        Some("--json") => {
            let list: Vec<serde_json::Value> = trace::ids().iter().take(50).filter_map(|id| trace::summary_of(id)).collect();
            println!("{}", serde_json::to_string(&list).unwrap_or_else(|_| "[]".into()));
            ExitCode::SUCCESS
        }
        _ => {
            let n = args.first().and_then(|a| a.parse::<usize>().ok()).unwrap_or(20);
            let ids = trace::ids();
            if ids.is_empty() {
                println!("No runs yet. Each task Waldo runs leaves its record in {}.", trace::root().display());
                if !trace::enabled() {
                    println!("Full traces, with screenshots, are off. `waldo traces on` turns them on.");
                }
                return ExitCode::SUCCESS;
            }
            for id in ids.iter().take(n) {
                let Some(s) = trace::summary_of(id) else { continue };
                let how = if s["outcome"]["stopped"] == true {
                    "stopped"
                } else if s["outcome"]["steered"] == true {
                    "steered"
                } else if s["outcome"]["ok"] == true {
                    "done"
                } else if s["outcome"]["ok"].is_null() {
                    "open"
                } else {
                    "failed"
                };
                let u = &s["usage"];
                let cost = u["cost_usd"].as_f64().map(|c| format!(" ${c:.3}")).unwrap_or_default();
                println!(
                    "{id}  [{how}]  {} steps  {} in / {} out{cost}  {}  {}",
                    s["tools"]["calls"].as_u64().unwrap_or(0),
                    tokens(u["input"].as_u64().unwrap_or(0) + u["cache_read"].as_u64().unwrap_or(0)),
                    tokens(u["output"].as_u64().unwrap_or(0)),
                    mb(s["bytes"].as_u64().unwrap_or(0)),
                    waldo_runtime::harness::cut(s["task"].as_str().unwrap_or(""), 60),
                );
            }
            println!(
                "\n{} runs in {} sessions, {} in {}. `waldo traces show ID` prints one. `waldo usage` sums them up.",
                ids.len(),
                store::session_ids().len(),
                mb(trace::total_bytes()),
                store::sessions_dir().display()
            );
            ExitCode::SUCCESS
        }
    }
}

/// `waldo usage [--days N] [--json]`: tokens, cost, time, and how often runs
/// went well, by AI and model.
pub fn usage_cmd(args: &[String]) -> ExitCode {
    let days = flag_value(args, "--days").and_then(|d| d.parse::<u64>().ok()).unwrap_or(30);
    let report = trace::usage_report(days);
    if args.iter().any(|a| a == "--json") {
        println!("{report}");
        return ExitCode::SUCCESS;
    }
    let line = |name: &str, g: &serde_json::Value| {
        let runs = g["runs"].as_u64().unwrap_or(0);
        let ok = g["ok"].as_u64().unwrap_or(0);
        let rate = if runs > 0 { ok * 100 / runs } else { 0 };
        let steps = g["tool_calls"].as_u64().unwrap_or(0) as f64 / runs.max(1) as f64;
        let mins = g["ms"].as_u64().unwrap_or(0) as f64 / 60_000.0;
        let cost = g["cost_usd"].as_f64().unwrap_or(0.0);
        println!(
            "{name:<40} {runs:>4} runs  {rate:>3}% done  {steps:>5.1} steps/run  {:>7} in  {:>7} cached  {:>7} out  {mins:>6.1} min  ${cost:.2}",
            tokens(g["input"].as_u64().unwrap_or(0)),
            tokens(g["cache_read"].as_u64().unwrap_or(0)),
            tokens(g["output"].as_u64().unwrap_or(0)),
        );
    };
    println!("Waldo usage, last {days} days\n");
    if let Some(groups) = report["by_model"].as_object() {
        if groups.is_empty() {
            println!("No runs yet. Every task Waldo runs adds a line to {}.", trace::usage_path().display());
            return ExitCode::SUCCESS;
        }
        for (name, g) in groups {
            line(&waldo_runtime::harness::cut(name, 40), g);
        }
    }
    println!();
    line("All", &report["total"]);
    println!("\nCost is what the AI's own command line reports. API key runs show tokens only.");
    ExitCode::SUCCESS
}

/// `waldo sessions [N] [--json]`: every session folder, newest first, with
/// its runs.
pub fn sessions_cmd(args: &[String]) -> ExitCode {
    let n = args.iter().find_map(|a| a.parse::<usize>().ok()).unwrap_or(20);
    let list: Vec<serde_json::Value> = store::session_ids()
        .into_iter()
        .take(n)
        .filter_map(|id| store::read_json(&store::sessions_dir().join(&id).join("session.json")))
        .collect();
    if args.iter().any(|a| a == "--json") {
        println!("{}", serde_json::to_string(&list).unwrap_or_else(|_| "[]".into()));
        return ExitCode::SUCCESS;
    }
    if list.is_empty() {
        println!("No sessions yet. Each time Waldo's box opens and runs a task, a folder appears in {}.", store::sessions_dir().display());
        return ExitCode::SUCCESS;
    }
    for s in &list {
        let runs = s["runs"].as_array().cloned().unwrap_or_default();
        let first = runs.first().and_then(|r| r["task"].as_str()).unwrap_or("");
        let when = s["started"].as_str().unwrap_or("").replace('T', " ");
        println!(
            "{}  {:<7} {}  {} {}  {}",
            s["id"].as_str().unwrap_or("?"),
            s["kind"].as_str().unwrap_or("?"),
            when.get(..19).unwrap_or(&when),
            runs.len(),
            if runs.len() == 1 { "run " } else { "runs" },
            waldo_runtime::harness::cut(first, 70)
        );
    }
    println!("\nEach session is a folder in {}, with one folder per run inside.", store::sessions_dir().display());
    ExitCode::SUCCESS
}

/// Every command here, by its first word. None when the word is not ours.
pub fn dispatch(args: &[String]) -> Option<ExitCode> {
    let rest = args.get(1..).unwrap_or(&[]);
    Some(match args.first().map(String::as_str)? {
        "steer" => steer(rest),
        "corner" => zone(Zone::Corner, rest),
        "edge" => zone(Zone::Edge, rest),
        "zones" | "zone" => zones(rest),
        "history" => history_cmd(rest),
        "transcript" => transcript(rest),
        "workflow" | "workflows" => workflow_cmd(rest),
        "traces" | "trace" => traces_cmd(rest),
        "sessions" | "session" => sessions_cmd(rest),
        "usage" => usage_cmd(rest),
        _ => return None,
    })
}
