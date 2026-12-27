//! Commands for steering, the stop zones, the history, saved workflows, and what
//! older versions left. Waldo.app's menu runs these too.

use serde_json::json;
use std::io::{BufRead, IsTerminal, Write};
use std::process::ExitCode;
use waldo_runtime::harness::cut;
use waldo_runtime::history::{self, Conversation, Keep};
use waldo_runtime::state::{self, Zone};
use waldo_runtime::{forget, session, workflows};

/// Asks a yes or no at the terminal. Anything but yes is a no, and so is having
/// no one to ask.
fn yes(question: &str) -> bool {
    if !std::io::stdin().is_terminal() {
        return false;
    }
    print!("{question} Type yes: ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).is_ok() && line.trim().eq_ignore_ascii_case("yes")
}

fn failed(why: &str) -> ExitCode {
    eprintln!("{why}");
    ExitCode::from(1)
}

/// `waldo steer TEXT`: a note for the AI while it works. Its next tool
/// result carries it. A note typed after its last step starts a follow-up.
pub fn steer(args: &[String]) -> ExitCode {
    let text = args.join(" ");
    if text.trim().is_empty() {
        println!("usage: waldo steer TEXT");
        return ExitCode::SUCCESS;
    }
    let Some(leads) = session::current().and_then(|t| t["pid"].as_i64()) else {
        return failed("Waldo is not working on a task, so there is nothing to steer.");
    };
    state::push_steer(&text, leads as i32);
    // A steer is a request to carry on with the new direction.
    if state::paused() {
        state::play();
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
            state::set_zone(z, on);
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

fn short(c: &Conversation) -> &str {
    &c.id()[..8]
}

/// One conversation, for a person to read.
fn show(c: &Conversation) {
    println!("{}  {}  {}", short(c), when(c.last), c.ai_name);
    for t in &c.turns {
        println!("\nYou: {}", t.asked);
        for n in &t.steers {
            println!("You, while he worked: {n}");
        }
        if !t.steps.is_empty() {
            println!("Steps: {}", t.steps.join(", "));
        }
        println!("Waldo: {}", if t.answer.is_empty() { "(no answer)" } else { &t.answer });
        println!("Ended: {}", t.ended);
    }
}

const HISTORY_USAGE: &str = "\
usage: waldo history [N]                    the newest N, 20 to start with
       waldo history show ID                read one
       waldo history carry-on ID TASK       go on from one, with a new task
       waldo history save ID [NAME]         save what you first asked as a workflow
       waldo history delete ID              delete one
       waldo history clear [--yes]          delete all of them
       waldo history keep [off|7|30|forever] [--clear]
                                            how many days a conversation stays
       waldo history bring-over             copy in the tasks of an older version";

/// `waldo history`: the person's own conversations, to find, carry on, and delete.
pub fn history_cmd(args: &[String]) -> ExitCode {
    history::tidy();
    let one = |i: usize| args.get(i).and_then(|id| history::find(id)).ok_or("No conversation goes by that. `waldo history` lists them.");
    match args.first().map(String::as_str) {
        Some("show") => match one(1) {
            Ok(c) => show(&c),
            Err(e) => return failed(e),
        },
        Some("carry-on") => match one(1) {
            Ok(c) if args.len() > 2 => {
                let mut task = vec!["--carry-on".to_string(), c.id().to_string()];
                task.extend_from_slice(&args[2..]);
                return crate::doit::run(&task);
            }
            Ok(_) => return failed("Say what Waldo should do next: waldo history carry-on ID TASK"),
            Err(e) => return failed(e),
        },
        Some("save") => match one(1) {
            Ok(c) => match workflows::save(&args[2..].join(" "), c.turns.first().map_or("", |t| &t.asked)) {
                Ok(w) => println!("Saved \"{}\": {}", w.name, w.task),
                Err(e) => return failed(&e),
            },
            Err(e) => return failed(e),
        },
        Some("delete") => match args.get(1).map(|id| history::delete(id)) {
            Some(Ok(true)) => println!("Deleted."),
            Some(Err(e)) => return failed(&e),
            _ => return failed("No conversation goes by that. `waldo history` lists them."),
        },
        Some("clear") => {
            let n = history::all().len();
            if !args.iter().any(|a| a == "--yes") && !yes(&format!("Delete all {n} conversations for good?")) {
                return failed("Nothing was deleted.");
            }
            match history::clear() {
                Ok(n) => println!("Deleted {n}. The history is empty."),
                Err(e) => return failed(&e),
            }
        }
        Some("keep") => {
            let Some(word) = args.get(1) else {
                println!("History: {}. {}", history::keep().label(), history::kept_words(history::keep()));
                return ExitCode::SUCCESS;
            };
            let Some(k) = Keep::parse(word) else {
                eprintln!("{HISTORY_USAGE}");
                return ExitCode::from(2);
            };
            if let Err(e) = history::set_keep(k) {
                return failed(&e);
            }
            println!("{}", history::kept_words(k));
            let n = history::all().len();
            if k == Keep::Off && n > 0 {
                if args.iter().any(|a| a == "--clear") || yes(&format!("Delete the {n} that are there too?")) {
                    match history::clear() {
                        Ok(n) => println!("Deleted {n}. The history is empty."),
                        Err(e) => return failed(&e),
                    }
                } else {
                    println!("{n} from before are still there. `waldo history clear` deletes them.");
                }
            }
        }
        Some("bring-over") => match history::bring_over() {
            Ok((came, old)) => {
                println!("Brought over {came}.");
                if old > 0 {
                    println!("{old} are older than the time you keep, so they were left out.");
                }
                println!("The old files are still there. `waldo forget` lists them.");
            }
            Err(e) => return failed(&e),
        },
        Some("--json") => println!("{}", history::library()),
        Some(word) if word.parse::<usize>().is_err() => {
            eprintln!("{HISTORY_USAGE}");
            return ExitCode::from(2);
        }
        count => {
            let n = count.and_then(|w| w.parse().ok()).unwrap_or(20);
            let list = history::all();
            if list.is_empty() {
                println!("No conversations. {}", history::kept_words(history::keep()));
                return ExitCode::SUCCESS;
            }
            for c in list.iter().take(n) {
                let ended = c.turns.last().map_or("", |t| &t.ended);
                println!("{}  {}  [{ended}]  {}", short(c), when(c.last), cut(c.turns.first().map_or("", |t| &t.asked), 80));
            }
            println!("\n{} `waldo history keep` changes that. `waldo history show ID` reads one.", history::kept_words(history::keep()));
        }
    }
    ExitCode::SUCCESS
}

fn size(bytes: u64) -> String {
    match bytes {
        0..=999 => format!("{bytes} B"),
        1_000..=999_999 => format!("{:.1} KB", bytes as f64 / 1e3),
        _ => format!("{:.1} MB", bytes as f64 / 1e6),
    }
}

/// `waldo forget [--yes]`: what older versions left, and its end after a yes.
pub fn forget_cmd(args: &[String]) -> ExitCode {
    let old = forget::list();
    if old.is_empty() {
        println!("Older versions of Waldo left nothing here.");
        return ExitCode::SUCCESS;
    }
    println!("Older versions of Waldo left this. This version does not use it.\n");
    for o in &old {
        println!("{:>10}  {}\n{:>10}  {}", size(o.bytes), o.path.display(), "", o.what);
    }
    println!("\n{} in all. Your settings, keys, workflows, and new history are not in this list.", size(old.iter().map(|o| o.bytes).sum()));
    if let Some(why) = forget::busy() {
        return failed(why);
    }
    if !args.iter().any(|a| a == "--yes") && !yes("Delete all of it for good?") {
        println!("Nothing was deleted. `waldo forget --yes` deletes it.");
        return ExitCode::SUCCESS;
    }
    let left: Vec<String> = old.iter().filter_map(|o| forget::remove(o).err()).collect();
    if !left.is_empty() {
        return failed(&format!("Some of it is still there:\n{}", left.join("\n")));
    }
    println!("Deleted.");
    ExitCode::SUCCESS
}

/// `waldo workflow [list|save NAME -- TASK|run NAME|delete NAME]`.
pub fn workflow_cmd(args: &[String]) -> ExitCode {
    match args.first().map(String::as_str) {
        None | Some("list") | Some("--json") => {
            let list = workflows::all();
            if args.iter().any(|a| a == "--json") {
                println!("{}", serde_json::to_string(&list).unwrap_or_else(|_| "[]".into()));
                return ExitCode::SUCCESS;
            }
            if list.is_empty() {
                println!("No saved workflows. Save one with `waldo workflow save NAME -- TASK`, or from Waldo's box.");
            }
            for w in list {
                println!("{:<28} {}", cut(&w.name, 28), cut(&w.task, 90));
            }
            ExitCode::SUCCESS
        }
        Some("save") => {
            let rest = &args[1..];
            let (name, task) = match rest.iter().position(|a| a == "--") {
                Some(i) => (rest[..i].join(" "), rest[i + 1..].join(" ")),
                None if rest.len() >= 2 => (rest[0].clone(), rest[1..].join(" ")),
                None => {
                    // No task given: save the last one in the history.
                    let name = rest.join(" ");
                    match history::find("last").and_then(|c| c.turns.into_iter().next()) {
                        Some(t) => (name, t.asked),
                        None => {
                            eprintln!("usage: waldo workflow save NAME -- TASK");
                            return ExitCode::from(2);
                        }
                    }
                }
            };
            match workflows::save(&name, &task) {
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
            match workflows::delete(&name) {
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
            let Some(w) = workflows::find(&name.join(" ")) else {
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

/// Every command here, by its first word. None when the word is not ours.
pub fn dispatch(args: &[String]) -> Option<ExitCode> {
    let rest = args.get(1..).unwrap_or(&[]);
    Some(match args.first().map(String::as_str)? {
        "steer" => steer(rest),
        "corner" => zone(Zone::Corner, rest),
        "edge" => zone(Zone::Edge, rest),
        "zones" | "zone" => zones(rest),
        "history" => history_cmd(rest),
        "forget" => forget_cmd(rest),
        "workflow" | "workflows" => workflow_cmd(rest),
        _ => return None,
    })
}
