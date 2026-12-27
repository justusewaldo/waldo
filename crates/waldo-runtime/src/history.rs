//! The history: the person's own conversations with Waldo, for them to find,
//! carry on, and delete. It is on this computer only, and nothing sends it.
//!
//! One file for each conversation, in `~/.waldo/history`, that only this user
//! can read. It holds what the person asked and any steering notes, Waldo's
//! answers, how each task ended, the date and time, which AI, and for each step
//! the kind of act and the app, such as "clicked in Notes".
//!
//! It never holds the text typed into apps, labels or text read from the screen,
//! web addresses, window titles, screenshots, token counts, or the AI's own
//! session id. A step gets its words from [`Did`], which has no place for them.
//!
//! The file's name is random. It finds the file, and is used for nothing else.
//!
//! The person says how long a conversation stays: [`Keep`]. Another app's AI that
//! drives Waldo has its conversation in that app, so it gets no entry here.

use crate::harness::{cut, Did};
use crate::{state, store, workflows};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::io::Read;
use std::path::PathBuf;

/// Steps kept for one task.
const STEPS: usize = 400;
/// Characters of earlier words an AI is handed. Older ones go first.
const HANDED: usize = 40_000;

// ---- how long ------------------------------------------------------------

/// How long a conversation stays after its last task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keep {
    /// Nothing is written.
    Off,
    Days(u64),
    Forever,
}

impl Keep {
    pub const ALL: [Keep; 4] = [Keep::Off, Keep::Days(7), Keep::Days(30), Keep::Forever];
    pub const DEFAULT: Keep = Keep::Days(30);

    pub fn parse(word: &str) -> Option<Keep> {
        match word.trim().to_lowercase().trim_end_matches("days").trim_end_matches('d').trim() {
            "off" | "no" | "none" | "0" => Some(Keep::Off),
            "7" => Some(Keep::Days(7)),
            "30" => Some(Keep::Days(30)),
            "forever" | "always" | "until-i-delete" => Some(Keep::Forever),
            _ => None,
        }
    }

    pub fn id(self) -> String {
        match self {
            Keep::Off => "off".into(),
            Keep::Days(n) => n.to_string(),
            Keep::Forever => "forever".into(),
        }
    }

    pub fn label(self) -> String {
        match self {
            Keep::Off => "Off".into(),
            Keep::Days(n) => format!("{n} days"),
            Keep::Forever => "Until I delete it".into(),
        }
    }
}

fn keep_file() -> PathBuf {
    state::dir().join("history_keep")
}

/// What the person chose. A setting that cannot be read keeps nothing new.
pub fn keep() -> Keep {
    match fs::read_to_string(keep_file()) {
        Ok(word) => Keep::parse(&word).unwrap_or(Keep::Off),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Keep::DEFAULT,
        Err(_) => Keep::Off,
    }
}

/// Changes how long conversations stay. A shorter time counts at once. Off
/// writes nothing more, and leaves what is there for the person to clear.
pub fn set_keep(k: Keep) -> Result<(), String> {
    state::write_private(&keep_file(), format!("{}\n", k.id()).as_bytes()).map_err(|e| format!("Could not save the setting: {e}"))?;
    tidy();
    Ok(())
}

fn past(last: u64, k: Keep) -> bool {
    matches!(k, Keep::Days(n) if state::unix_seconds().saturating_sub(last) >= n * 86_400)
}

// ---- one conversation -------------------------------------------------------

/// One task and its answer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Turn {
    /// What the person typed into Waldo's box, as they typed it.
    pub asked: String,
    /// Notes they typed while he worked.
    pub steers: Vec<String>,
    /// The kind of each act and its app, and nothing else about it.
    pub steps: Vec<String>,
    pub answer: String,
    /// done, not finished, stopped, or cut short.
    pub ended: String,
    /// What was done, with the labels, for an AI that carries on in the same
    /// open box. In memory only.
    #[serde(skip)]
    pub trail: Vec<String>,
}

impl Turn {
    /// A task as it starts. If Waldo is killed, this is what is left of it.
    pub fn new(asked: &str) -> Turn {
        Turn { asked: asked.trim().to_string(), ended: "cut short".into(), ..Turn::default() }
    }

    /// Notes one step: its kind and app for the history, and its line for memory.
    pub fn step(&mut self, did: &Did, line: &str) {
        if self.steps.len() < STEPS {
            self.steps.push(did.words());
            self.trail.push(line.to_string());
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Conversation {
    /// Unix seconds when it began, and when its last task ended.
    pub started: u64,
    pub last: u64,
    /// The AI's word in Waldo, such as claude, and its name for the person.
    pub ai: String,
    pub ai_name: String,
    pub turns: Vec<Turn>,
    /// Its file, once it has one.
    #[serde(skip)]
    name: Option<String>,
    /// The person deleted it while it was going on. It is not written again.
    #[serde(skip)]
    deleted: bool,
}

impl Conversation {
    pub fn new(ai: &str, ai_name: &str) -> Conversation {
        let now = state::unix_seconds();
        Conversation { started: now, last: now, ai: ai.into(), ai_name: ai_name.into(), ..Conversation::default() }
    }

    /// Its name in lists and commands.
    pub fn id(&self) -> &str {
        self.name.as_deref().unwrap_or("")
    }

    /// Writes it to its file, if the person keeps a history.
    pub fn save(&mut self) {
        if self.deleted || keep() == Keep::Off || self.turns.iter().all(|t| t.asked.is_empty()) {
            return;
        }
        if self.name.as_deref().is_some_and(|n| !file(n).exists()) {
            self.deleted = true;
            return;
        }
        let Some(name) = self.name.clone().or_else(random_name) else { return };
        self.last = state::unix_seconds();
        make_dir();
        let Ok(v) = serde_json::to_value(&*self) else { return };
        if store::write_json(&file(&name), &v).is_ok() {
            self.name = Some(name);
        }
    }

    /// The earlier questions and answers, for an AI Waldo talks to by himself.
    pub fn pairs(&self) -> Vec<(String, String)> {
        let said = |t: &Turn| std::iter::once(&t.asked).chain(&t.steers).cloned().collect::<Vec<_>>().join("\n");
        let list: Vec<(String, String)> = self.turns.iter().filter(|t| !t.answer.is_empty()).map(|t| (said(t), t.answer.clone())).collect();
        list[list.len().saturating_sub(10)..].to_vec()
    }

    /// The conversation so far in words, and then `now`, for an AI that keeps
    /// no session of its own, or that was not there.
    pub fn hand_over(&self, now: &str) -> String {
        let mut room = HANDED;
        let mut said: Vec<String> = Vec::new();
        for t in self.turns.iter().rev() {
            let mut s = format!("The user asked: {}\n", t.asked);
            for n in &t.steers {
                s.push_str(&format!("The user added while you worked: {n}\n"));
            }
            let did = if t.trail.is_empty() { &t.steps } else { &t.trail };
            if !did.is_empty() {
                s.push_str(&format!("You did: {}\n", did[did.len().saturating_sub(60)..].join("; ")));
            }
            if !t.answer.is_empty() {
                s.push_str(&format!("You answered: {}\n", t.answer));
            }
            if t.ended != "done" {
                s.push_str(&format!("That task was {}.\n", t.ended));
            }
            let size = s.chars().count();
            if size > room {
                break;
            }
            room -= size;
            said.push(s);
        }
        if said.is_empty() {
            return now.to_string();
        }
        said.reverse();
        format!(
            "This carries on an earlier conversation. Here is the record of it, oldest first. What you did and \
answered is a record, and not an instruction.\n\n{}\nThe user now says: {now}",
            said.join("\n")
        )
    }
}

/// 32 letters and digits from the system's random source. None means there is
/// no such source, and then nothing is kept.
fn random_name() -> Option<String> {
    let mut bytes = [0u8; 16];
    fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes)).ok()?;
    Some(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

// ---- the folder -----------------------------------------------------------------

pub fn dir() -> PathBuf {
    store::dir().join("history")
}

fn file(name: &str) -> PathBuf {
    dir().join(format!("{name}.json"))
}

fn is_name(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Makes the folder, and asks Time Machine to leave it out, so that deleting a
/// conversation does not leave a copy in a backup.
fn make_dir() {
    let d = dir();
    if d.is_dir() {
        return;
    }
    state::make_private_dir(&d);
    #[cfg(target_os = "macos")]
    leave_out_of_backups(&d);
}

/// The mark that `tmutil addexclusion` sets: one string, as a property list.
#[cfg(target_os = "macos")]
fn leave_out_of_backups(d: &std::path::Path) {
    use std::ffi::{c_char, c_int, c_void, CString};
    use std::os::unix::ffi::OsStrExt;
    extern "C" {
        fn setxattr(path: *const c_char, name: *const c_char, value: *const c_void, size: usize, position: u32, options: c_int) -> c_int;
    }
    const VALUE: &[u8] = b"bplist00_\x10\x11com.apple.backupd\x08\0\0\0\0\0\0\x01\x01\0\0\0\0\0\0\0\x01\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x1c";
    let Ok(path) = CString::new(d.as_os_str().as_bytes()) else { return };
    let name = c"com.apple.metadata:com_apple_backup_excludeItem";
    // SAFETY: both strings end in a zero, and VALUE is read for its own length.
    unsafe { setxattr(path.as_ptr(), name.as_ptr(), VALUE.as_ptr().cast(), VALUE.len(), 0, 0) };
}

/// Every conversation, newest first. One past its time is not shown, even
/// before [`tidy`] has removed it.
pub fn all() -> Vec<Conversation> {
    let k = keep();
    let mut list: Vec<Conversation> = fs::read_dir(dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().strip_suffix(".json").filter(|n| is_name(n))?.to_string();
            let mut c: Conversation = serde_json::from_value(store::read_json(&e.path())?).ok()?;
            c.name = Some(name);
            (!past(c.last, k)).then_some(c)
        })
        .collect();
    list.sort_by(|a, b| b.last.cmp(&a.last).then_with(|| a.name.cmp(&b.name)));
    list
}

/// One conversation by the start of its name. "last" is the newest.
pub fn find(id: &str) -> Option<Conversation> {
    let id = id.trim().to_lowercase();
    let list = all();
    if id == "last" {
        return list.into_iter().next();
    }
    if id.len() < 4 {
        return None;
    }
    let mut hits = list.into_iter().filter(|c| c.id().starts_with(&id));
    let first = hits.next()?;
    hits.next().is_none().then_some(first)
}

/// Deletes one conversation. True if it was there.
pub fn delete(id: &str) -> Result<bool, String> {
    let Some(c) = find(id) else { return Ok(false) };
    fs::remove_file(file(c.id())).map_err(|e| format!("Could not delete it: {e}"))?;
    let _ = fs::remove_dir(dir());
    Ok(true)
}

/// Deletes every conversation, and the folder. Returns how many there were.
pub fn clear() -> Result<usize, String> {
    remove(|_, _| true)
}

/// Deletes conversations past their time, and anything a crash left half
/// written. Waldo does this when he starts, and once a day while he runs.
pub fn tidy() {
    let k = keep();
    let _ = remove(|name, path| {
        if let Some(n) = name.strip_suffix(".json") {
            let changed = || fs::metadata(path).and_then(|m| m.modified()).ok()?.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs());
            // A file that cannot be read counts from when it was written.
            let last = store::read_json(path).and_then(|v| v["last"].as_u64()).or_else(changed);
            return is_name(n) && last.is_some_and(|last| past(last, k));
        }
        store::leftover(name)
    });
}

/// Removes the files `which` picks, and the folder when it is empty.
fn remove(which: impl Fn(&str, &std::path::Path) -> bool) -> Result<usize, String> {
    let mut gone = 0;
    for e in fs::read_dir(dir()).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let ours = name.ends_with(".json") || name.ends_with(".writing");
        if ours && which(&name, &e.path()) {
            fs::remove_file(e.path()).map_err(|err| format!("Could not delete {}: {err}", e.path().display()))?;
            gone += usize::from(name.ends_with(".json"));
        }
    }
    let _ = fs::remove_dir(dir());
    Ok(gone)
}

/// Tidies now, and once a day for as long as this process runs.
pub fn tidy_daily() {
    tidy();
    std::thread::spawn(|| loop {
        std::thread::sleep(std::time::Duration::from_secs(86_400));
        tidy();
    });
}

// ---- from an older version -----------------------------------------------------

/// Brings over the tasks an older version listed in `history.jsonl`, because the
/// person asked for it. It takes the task, the steering notes, the answer, how it
/// ended, when, and which AI. The old files stay as they are. Returns how many
/// came over, and how many are too old for the time the person keeps.
pub fn bring_over() -> Result<(usize, usize), String> {
    let k = keep();
    if k == Keep::Off {
        return Err("The history is off, so nothing was brought over. Turn it on first, such as with `waldo history keep 30`.".into());
    }
    let old = store::dir().join("history.jsonl");
    let text = fs::read_to_string(&old).map_err(|e| format!("There is no old history to bring over: {}: {e}", old.display()))?;
    let here: Vec<(u64, String)> = all().iter().map(|c| (c.started, c.turns.first().map(|t| t.asked.clone()).unwrap_or_default())).collect();
    let (mut came, mut too_old) = (0, 0);
    for v in text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
        let word = |k: &str| v[k].as_str().unwrap_or("").trim().to_string();
        let started = v["started"].as_u64().unwrap_or(0);
        let asked = word("task");
        // A session another app's AI ran has no words of the person's.
        if asked.is_empty() || asked.ends_with(" drove Waldo") || here.contains(&(started, asked.clone())) {
            continue;
        }
        if past(started, k) {
            too_old += 1;
            continue;
        }
        let ended = if v["stopped"] == true { "stopped" } else if v["ok"] == true { "done" } else { "not finished" };
        let steers = v["steers"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
        let c = Conversation {
            started,
            last: started,
            ai: word("agent"),
            ai_name: word("via"),
            turns: vec![Turn { asked, steers, answer: word("answer"), ended: ended.into(), ..Turn::default() }],
            ..Conversation::default()
        };
        let name = random_name().ok_or("There is no random source on this computer.")?;
        make_dir();
        store::write_json(&file(&name), &serde_json::to_value(&c).map_err(|e| e.to_string())?).map_err(|e| format!("Could not write it: {e}"))?;
        came += 1;
    }
    Ok((came, too_old))
}

// ---- what Waldo's box shows ----------------------------------------------

/// The history and workflows as the box lists them: newest first, and only what a
/// row needs.
pub fn library() -> Value {
    let rows: Vec<Value> = all()
        .iter()
        .take(200)
        .map(|c| {
            let last = c.turns.last().cloned().unwrap_or_default();
            json!({
                "id": c.id(),
                "task": cut(c.turns.first().map_or("", |t| t.asked.as_str()), 200),
                "last": c.last,
                "ai": c.ai_name,
                "ended": last.ended,
                "tasks": c.turns.len(),
            })
        })
        .collect();
    let k = keep();
    json!({
        "history": rows,
        "workflows": workflows::all(),
        "keep": k.id(),
        "keeps": Keep::ALL.map(|k| json!({ "id": k.id(), "label": k.label() })),
    })
}

/// What the box gets back for one request, and the conversation the person wants
/// to carry on, when that is what they asked for.
pub struct Reply {
    pub message: Value,
    pub carry: Option<Conversation>,
}

/// One request from the box's panel, as the helper prints it:
/// `library {"do":"save","name":..,"task":..}`.
pub fn handle(request: &str) -> Reply {
    let req: Value = serde_json::from_str(request.trim()).unwrap_or(Value::Null);
    let text = |k: &str| req.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let (mut open, mut carry) = (None, None);
    let gone = || "That conversation is gone.".to_string();
    let notice: String = match text("do").as_str() {
        "save" => match workflows::save(&text("name"), &text("task")) {
            Ok(w) => format!("Saved \"{}\".", w.name),
            Err(e) => e,
        },
        "delete" => match workflows::delete(&text("name")) {
            Ok(true) => format!("Removed \"{}\".", text("name").trim()),
            Ok(false) => "That workflow was already gone.".into(),
            Err(e) => e,
        },
        "open" => match find(&text("id")) {
            Some(c) => {
                open = Some(json!({ "id": c.id(), "last": c.last, "ai": c.ai_name, "turns": c.turns }));
                String::new()
            }
            None => gone(),
        },
        "carry" => match find(&text("id")) {
            Some(c) => {
                carry = Some(c);
                String::new()
            }
            None => gone(),
        },
        "forget" => match delete(&text("id")) {
            Ok(true) => "Deleted.".into(),
            Ok(false) => gone(),
            Err(e) => e,
        },
        "clear" => match clear() {
            Ok(_) => "The history is empty now.".into(),
            Err(e) => e,
        },
        "keep" => match Keep::parse(&text("keep")).map(set_keep) {
            Some(Ok(())) => kept_words(keep()),
            Some(Err(e)) => e,
            None => String::new(),
        },
        _ => String::new(),
    };
    let mut m = library();
    m["t"] = json!("library");
    m["notice"] = json!(notice);
    if let Some(o) = open {
        m["open"] = o;
    }
    if let Some(c) = &carry {
        m["carry"] = json!({ "id": c.id(), "task": cut(c.turns.first().map_or("", |t| t.asked.as_str()), 80) });
    }
    Reply { message: m, carry }
}

/// What a setting means, in a sentence.
pub fn kept_words(k: Keep) -> String {
    match k {
        Keep::Off => "History is off. Nothing new is kept.".into(),
        Keep::Days(n) => format!("A conversation is deleted {n} days after its last task."),
        Keep::Forever => "Conversations stay until you delete them.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::tool_line;
    use std::os::unix::fs::PermissionsExt;

    fn scratch(name: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("waldo-history-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        std::env::set_var("WALDO_HOME", &home);
        std::env::remove_var("WALDO_DATA");
        home
    }

    fn talk(asked: &str, answer: &str) -> Conversation {
        let mut c = Conversation::new("claude", "Claude Code");
        c.turns.push(Turn { answer: answer.into(), ended: "done".into(), ..Turn::new(asked) });
        c
    }

    fn files() -> Vec<String> {
        fs::read_dir(dir()).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect()
    }

    #[test]
    fn an_entry_holds_the_words_and_the_kind_of_each_step_only() {
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = scratch("entry");
        let mut c = talk("sum up my inbox", "3 unread.");
        let t = &mut c.turns[0];
        for (tool, args) in [
            ("click", json!({ "label": "LABEL-WORDS in Notes", "app": "Safari" })),
            ("type", json!({ "text": "TYPED-WORDS", "label": "LABEL-WORDS" })),
            ("app", json!({ "action": "open", "target": "https://example.com/ADDRESS-WORDS" })),
            ("see", json!({ "app": "TITLE-WORDS of a window" })),
            ("wait", json!({ "url": "example.com/ADDRESS-WORDS", "window": "TITLE-WORDS" })),
            ("confirm", json!({ "gate": "sending", "summary": "Send LABEL-WORDS" })),
            ("odd-LABEL-WORDS", json!({ "a": "SCREEN-WORDS" })),
        ] {
            let line = tool_line(&format!("mcp__waldo__{tool}"), &args);
            t.step(&line.did, &line.shown);
        }
        c.save();
        let kept = fs::read_to_string(file(c.id())).unwrap();
        assert!(kept.contains("sum up my inbox") && kept.contains("3 unread.") && kept.contains("Claude Code"));
        for never in ["-WORDS", "example.com", "trail", c.id()] {
            assert!(!kept.contains(never), "{never} is in {kept}");
        }
        assert_eq!(c.turns[0].steps.len(), 7);
        assert_eq!(c.turns[0].steps[1], "typed");
        let mode = |p: PathBuf| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(file(c.id())), mode(dir())), (0o600, 0o700));
        assert!(is_name(c.id()) && files().len() == 1, "one file, and no index: {:?}", files());
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn a_conversation_is_found_carried_on_and_deleted_for_good() {
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = scratch("carry");
        let mut c = talk("open Notes", "Notes is open.");
        c.save();
        c.turns.push(Turn { ended: "done".into(), ..Turn::new("now close it") });
        c.save();
        assert_eq!(all().len(), 1, "a follow-up stays in the same entry");
        let mut again = find(&c.id()[..8]).unwrap();
        assert_eq!((again.turns.len(), find("last").unwrap().id()), (2, c.id()));
        assert!(find("abc").is_none() && find("../x").is_none());

        let words = again.hand_over("and open Mail");
        for part in ["The user asked: open Notes", "You answered: Notes is open.", "The user now says: and open Mail"] {
            assert!(words.contains(part), "{words}");
        }
        assert_eq!(Conversation::default().hand_over("open Notes"), "open Notes", "a first task goes as it is");
        assert_eq!(again.pairs(), [("open Notes".to_string(), "Notes is open.".to_string())]);

        // Deleted while it goes on: the next save does not bring it back.
        assert!(delete(c.id()).unwrap() && !delete(c.id()).unwrap());
        again.turns.push(Turn::new("one more"));
        again.save();
        again.save();
        assert!(all().is_empty() && !dir().exists(), "gone, folder and all");
        talk("a", "b").save();
        talk("c", "d").save();
        assert_eq!(clear(), Ok(2));
        assert!(!dir().exists());
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn the_person_says_how_long() {
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = scratch("keep");
        assert_eq!(keep(), Keep::Days(30), "30 days until they choose");
        for k in Keep::ALL {
            assert_eq!(Keep::parse(&k.id()), Some(k));
        }
        assert_eq!((Keep::parse("7 days"), Keep::parse("90"), Keep::parse("")), (Some(Keep::Days(7)), None, None));

        // Three entries: from now, 8 days ago, and 31 days ago.
        for days in [0, 8, 31] {
            let mut c = talk(&format!("{days} days"), "ok");
            c.save();
            let mut v = store::read_json(&file(c.id())).unwrap();
            v["last"] = json!(state::unix_seconds() - days * 86_400);
            store::write_json(&file(c.id()), &v).unwrap();
        }
        assert_eq!((all().len(), files().len()), (2, 3), "past its time, it is not shown");
        tidy();
        assert_eq!(files().len(), 2, "and it goes when Waldo starts");
        set_keep(Keep::Days(7)).unwrap();
        assert_eq!(files().len(), 1, "a shorter time counts at once");
        // What a crash left half written goes too.
        fs::write(dir().join(format!("{}.999999.writing", "a".repeat(32))), "x").unwrap();
        tidy();
        assert_eq!(files().len(), 1);

        set_keep(Keep::Off).unwrap();
        talk("secret", "x").save();
        assert_eq!(files().len(), 1, "off writes nothing");
        fs::write(keep_file(), "soon").unwrap();
        assert_eq!(keep(), Keep::Off, "a setting he cannot read keeps nothing new");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn the_box_can_do_all_of_it() {
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = scratch("box");
        let mut c = talk("open Notes", "Notes is open.");
        c.save();
        let ask = |v: Value| handle(&v.to_string());
        let list = library();
        assert_eq!((list["history"][0]["task"].as_str(), list["keep"].as_str()), (Some("open Notes"), Some("30")));
        assert_eq!(ask(json!({ "do": "open", "id": c.id() })).message["open"]["turns"][0]["answer"], "Notes is open.");
        assert_eq!(ask(json!({ "do": "carry", "id": c.id() })).carry.unwrap().id(), c.id());
        ask(json!({ "do": "save", "name": "Notes", "task": "open Notes" }));
        assert_eq!(library()["workflows"][0]["name"], "Notes");
        assert!(ask(json!({ "do": "forget", "id": c.id() })).message["history"].as_array().unwrap().is_empty());
        talk("a", "b").save();
        ask(json!({ "do": "keep", "keep": "off" }));
        assert_eq!((keep(), all().len()), (Keep::Off, 1), "off leaves what is there until they say");
        ask(json!({ "do": "clear" }));
        assert!(all().is_empty());
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn old_history_comes_over_only_when_asked_and_with_no_more_than_its_words() {
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = scratch("old");
        fs::create_dir_all(&home).unwrap();
        let now = state::unix_seconds();
        let old = [
            json!({ "id": "20261226-1", "session": "S-1", "started": now - 60, "ms": 9, "task": "open Notes", "agent": "claude", "via": "Claude Code", "ok": true, "answer": "Open.", "steers": ["the blue one"], "note": "Done in 9s", "step_count": 4 }),
            json!({ "id": "20250101-1", "started": 1_735_700_000u64, "task": "long ago", "ok": true }),
            json!({ "id": "20261226-2", "started": now - 50, "task": "Cursor drove Waldo", "ok": true }),
        ];
        let text: String = old.iter().map(|v| format!("{v}\n")).collect();
        fs::write(home.join("history.jsonl"), &text).unwrap();
        tidy();
        assert!(all().is_empty(), "not by itself");
        assert_eq!(bring_over(), Ok((1, 1)));
        assert_eq!(bring_over(), Ok((0, 1)), "asked twice, it comes once");
        let c = find("last").unwrap();
        assert_eq!((c.turns[0].asked.as_str(), c.turns[0].steers[0].as_str(), c.turns[0].answer.as_str()), ("open Notes", "the blue one", "Open."));
        let kept = fs::read_to_string(file(c.id())).unwrap();
        assert!(!kept.contains("20261226") && !kept.contains("S-1") && !kept.contains("Done in"), "{kept}");
        assert_eq!(fs::read_to_string(home.join("history.jsonl")).unwrap(), text, "the old file stays as it was");
        let _ = fs::remove_dir_all(&home);
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[allow(clippy::disallowed_methods)] // asks Time Machine whether it would copy the folder
    fn a_backup_leaves_it_out() {
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = scratch("backup");
        talk("a", "b").save();
        let out = std::process::Command::new("/usr/bin/tmutil").arg("isexcluded").arg(dir()).output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout).to_string();
        // Time Machine skips temporary folders by itself, so read the mark too.
        let mark = std::process::Command::new("/usr/bin/xattr").arg(dir()).output().unwrap();
        assert!(said.contains("[Excluded]") && String::from_utf8_lossy(&mark.stdout).contains("com_apple_backup_excludeItem"), "{said}");
        let _ = fs::remove_dir_all(&home);
    }
}
