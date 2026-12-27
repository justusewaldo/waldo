//! The tools. One `Executor` lives for one session and holds what the model
//! last saw, so `click 12` means the twelfth line of the last `see`.

use crate::apps::{self, AppInfo, Seen};
use crate::ax::{self, Element, Node, WalkOpts};
use crate::exhaust::{self, Exhaust};
use crate::gate::{self, Act, Answer, Gate, Hit, Labeled, Policy, Rule, Spot, Ticket};
use crate::geom::{Rect, View};
use crate::hooks::{ActionHint, ActionKind, Hooks, NoopHooks};
use crate::input::{self, Button, Chord};
use crate::screen;
use crate::state::{self, Zone};
use crate::verify::{self, Outcome, Way};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::thread::sleep;
use std::time::{Duration, Instant};

pub struct Output {
    pub text: String,
    /// A JPEG the model should look at.
    pub image: Option<Vec<u8>>,
    pub is_error: bool,
}

fn done(text: impl Into<String>) -> Result<Output, String> {
    Ok(Output { text: text.into(), image: None, is_error: false })
}

const STOPPED: &str = "Stopped by the user. Nothing was done. Do not retry and do not look for \
another way. Tell the user you have stopped and wait. They resume with `waldo resume`.";

const DENIED: &str = "Nothing was done. Do not retry it and do not reach the same result another \
way. Tell the user what you wanted to do and why.";

/// True when `(x, y)` sits on the outer right edge of a display, with no
/// other display immediately to its right.
fn in_right_edge(x: f64, y: f64) -> bool {
    let displays = screen::displays();
    for d in &displays {
        let b = d.bounds;
        let max_x = b.x + b.w;
        if y >= b.y && y <= b.y + b.h && x >= max_x - 4.0 && x <= max_x {
            let beyond_x = max_x + 4.0;
            if !displays.iter().any(|o| o.index != d.index && o.bounds.contains(beyond_x, y)) {
                return true;
            }
        }
    }
    false
}

/// The last look at Stop and Pause, on the line right before an act. A wait, a
/// question, or a slow app can come between the first look and the act. `done`
/// says what this call has done so far.
fn may_act(hooks: &mut dyn Hooks, done: &str) -> Result<(), String> {
    // A stop is in place before it clears a pause, so it is read last.
    let paused = hooks.check_interrupt(done);
    if state::stopped() {
        return Err(stopped_after(done));
    }
    paused.map_or(Ok(()), Err)
}

/// The stop switch was thrown in the middle of typing.
fn stopped_after(done: &str) -> String {
    format!(
        "Stopped by the user after {done}. The rest was not done. Do not retry and do not look for \
another way. Tell the user you have stopped and wait. They resume with `waldo resume`."
    )
}

const LOCKED: &str = "The Mac is locked. Nothing was done. Do not try to unlock it, and do not try again. Stop, \
tell the user what is done and what is not, and ask them to unlock the Mac.";

/// Nothing Waldo does can land behind the lock screen.
fn unlocked(locked: bool) -> Result<(), String> {
    if locked {
        Err(LOCKED.into())
    } else {
        Ok(())
    }
}

const BROWSERS: &[&str] = &[
    "com.apple.safari", "com.google.chrome", "com.brave.browser", "com.microsoft.edgemac",
    "company.thebrowser.browser", "org.mozilla.firefox", "com.vivaldi.vivaldi",
    "com.operasoftware.opera", "org.chromium.chromium", "app.zen-browser.zen",
    "com.kagi.kagimacos", "com.duckduckgo.macos.browser", "company.thebrowser.dia",
];

fn is_browser(bundle: &str) -> bool {
    let b = bundle.to_lowercase();
    BROWSERS.iter().any(|x| b.starts_with(x))
}

/// True when the window on top at a point is Waldo's own. The accessibility
/// API may not say so for a menu bar item. The overlay covers every display and
/// lets clicks through, so it does not count.
fn waldo_at(x: f64, y: f64) -> bool {
    screen::windows_excluding(Some("waldo-overlay"))
        .iter()
        .find(|w| w.frame.contains(x, y))
        .is_some_and(|w| gate::is_waldo(&w.title, &w.app))
}

/// What has the keyboard focus, as the gate needs to know it.
#[derive(Default)]
struct Focus {
    el: Option<Element>,
    short: String,
    label: String,
    terminal: bool,
    editing: bool,
    waldo: bool,
}

impl Focus {
    /// Text that goes here may be a password: a password field, or a terminal,
    /// where one is typed after a prompt that Waldo cannot read.
    fn secret(&self) -> bool {
        self.short == "securefield" || self.terminal
    }

    /// The same element, or neither can be told.
    fn same(&self, other: &Focus) -> bool {
        match (&self.el, &other.el) {
            (Some(a), Some(b)) => a.same(b),
            (None, None) => true,
            _ => false,
        }
    }

    fn name(&self) -> String {
        Executor::describe_target(if self.short.is_empty() { "field" } else { &self.short }, &self.label)
    }
}

fn says_terminal(app: &AppInfo, el: &Element, label: &str) -> bool {
    gate::is_terminal_field(&app.bundle, label, &el.strings("AXDOMClassList"))
}

fn focus_in(app: &AppInfo) -> Focus {
    let Some(el) = ax::focused_element() else { return Focus::default() };
    let d = el.describe();
    let owner = el.pid().filter(|p| *p != app.pid).and_then(apps::resolve);
    Focus {
        terminal: says_terminal(app, &el, &d.label),
        editing: ax::edits_text(&el, &d.short),
        waldo: owner.is_some_and(|a| gate::is_waldo(&a.bundle, &a.name)),
        short: d.short,
        label: d.label,
        el: Some(el),
    }
}

/// A text on its way into an app, piece by piece.
struct Typing {
    front: AppInfo,
    /// Where the last piece went.
    at: Focus,
    t: Ticket,
    /// What the person has said yes to in this call.
    okay: Vec<Hit>,
    typed: usize,
    total: usize,
    fast: bool,
}

/// The labels of the control a click here would press. None for a field,
/// where a click only puts the caret.
fn pressed_labels(el: &Element) -> Vec<Labeled> {
    if gate::takes_text(&el.describe().short) {
        return Vec::new();
    }
    match ax::label_chain(el) {
        (chain, true) => chain.into_iter().map(|label| Labeled { label, control: true }).collect(),
        _ => Vec::new(),
    }
}

/// The facts about an `app open`.
fn open_act(name: Option<&str>, target: Option<&str>) -> Act {
    let (name, target) = (name.unwrap_or(""), target.unwrap_or(""));
    // A link on disk is judged by the file it leads to, too.
    let real = std::fs::canonicalize(target).ok().map(|p| p.display().to_string()).filter(|p| p != target);
    let web = target.to_lowercase().starts_with("http");
    // Waldo by name, by path, or as the thing to open.
    let waldo = [name, target, real.as_deref().unwrap_or("")].iter().any(|p| {
        let last = p.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_lowercase();
        last.trim_end_matches(".app") == "waldo" && (last.ends_with(".app") || !name.is_empty() && *p == name)
    });
    Act {
        verb: "open".into(),
        app_name: if waldo { "Waldo".into() } else { name.into() },
        app_bundle: name.into(),
        url: if web { target.into() } else { String::new() },
        runs: apps::can_run(target),
        target: real.unwrap_or_else(|| target.into()),
        ..Default::default()
    }
}

/// Text for the person to read before it goes into a terminal: line breaks
/// show, and what does not fit is counted, so nothing hides past the end.
fn legible(text: &str) -> String {
    let shown: String = text
        .chars()
        .take(500)
        .map(|c| match c {
            '\n' => "\u{23CE}\n".to_string(),
            c if c.is_control() => c.escape_default().to_string(),
            c => c.to_string(),
        })
        .collect();
    match text.chars().count().saturating_sub(500) {
        0 => shown,
        more => format!("{shown}\n(and {more} more characters)"),
    }
}

enum Target {
    Node { el: Element, short: String, label: String, actionable: bool, pid: i32 },
    Point { x: f64, y: f64 },
}

pub struct Executor {
    policy: Result<Policy, String>,
    table: Vec<Node>,
    view: View,
    woken: HashSet<i32>,
    /// One-shot approvals from `confirm`, good for the next gated action of
    /// that kind, in the place where the person gave it.
    passes: HashMap<Gate, (Instant, Vec<Spot>)>,
    /// The app `see` read last. `confirm` is most likely about that one.
    looked: Option<i32>,
    /// Timed approvals for one app or place.
    windows: HashMap<(Gate, String), Instant>,
    gate_timeout: Duration,
    max_edge: f64,
    hide_text: bool,
    aimed: bool,
    /// The last act through the gate waited for the person.
    asked: bool,
    exhaust: Exhaust,
    domains: HashMap<i32, String>,
    hooks: Box<dyn Hooks>,
}

fn s<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty())
}

fn b(args: &Value, key: &str, default: bool) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn n(args: &Value, key: &str) -> Option<f64> {
    let v = args.get(key)?;
    v.as_f64().or_else(|| v.as_str().and_then(|t| t.trim().parse().ok()))
}

/// Web pages squash what is scrolled away into a sliver at the edge.
fn in_view(f: &Rect) -> bool {
    f.w >= 3.0 && f.h >= 3.0
}

fn on_screen(frame: Option<Rect>) -> Option<Rect> {
    frame.filter(in_view)
}

/// How many elements `see` lists when not asked for more.
const LEAN_MAX: usize = 40;

/// Maximum steps allowed inside one `run` call.
const MAX_RUN_STEPS: usize = 20;

/// Maximum wall-clock duration allowed for one `run` call.
const MAX_RUN_BUDGET: Duration = Duration::from_secs(30);

/// Picks which elements a `see` lists. `ranks` holds one rank per element, in
/// tree order: 0 for a control in view, 1 for text in view, 2 for a control
/// scrolled away, 3 for text scrolled away. Lower ranks fill the room first,
/// and only ranks below `upto` are listed. Returns positions in tree order.
fn pick(ranks: &[u8], max: usize, upto: u8) -> Vec<usize> {
    let mut picked: Vec<usize> = Vec::new();
    for r in 0..upto {
        let room = max.saturating_sub(picked.len());
        picked.extend((0..ranks.len()).filter(|&k| ranks[k] == r).take(room));
    }
    picked.sort_unstable();
    picked
}

#[cfg(test)]
mod pick_tests {
    use super::pick;

    #[test]
    fn controls_in_view_fill_the_room_first_and_order_is_kept() {
        // text, control, scrolled control, control, text
        let ranks = [1, 0, 2, 0, 1];
        assert_eq!(pick(&ranks, 2, 4), vec![1, 3]);
        assert_eq!(pick(&ranks, 3, 4), vec![0, 1, 3]);
        assert_eq!(pick(&ranks, 10, 4), vec![0, 1, 2, 3, 4]);
    }

    #[test]
    fn lean_leaves_out_what_is_scrolled_away() {
        let ranks = [1, 0, 2, 0, 3];
        assert_eq!(pick(&ranks, 40, 2), vec![0, 1, 3]);
    }

    #[test]
    fn known_exhaust_controls_make_the_cut_ahead_of_unvisited_links() {
        let mut ranks = vec![1u8; 45];
        ranks.extend([0, 0, 0]);
        let picked = pick(&ranks, 40, 3);
        assert_eq!(picked.len(), 40);
        assert!(picked.contains(&45) && picked.contains(&46) && picked.contains(&47));
        assert_eq!(&picked[37..], &[45, 46, 47]);
    }
}

fn quote(label: &str) -> String {
    format!("\"{}\"", label.replace('"', "'"))
}

impl Default for Executor {
    fn default() -> Self {
        Self::new()
    }
}

impl Executor {
    pub fn new() -> Executor {
        Self::with_hooks(Box::new(NoopHooks))
    }

    pub fn with_hooks(hooks: Box<dyn Hooks>) -> Executor {
        let displays = screen::displays();
        let max_edge = std::env::var("WALDO_MAX_EDGE")
            .ok()
            .and_then(|v| v.parse::<f64>().ok())
            .map(|v| v.clamp(640.0, 4096.0))
            .unwrap_or(1568.0);
        let gate_secs = std::env::var("WALDO_GATE_TIMEOUT")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map(|v| v.clamp(3, 600))
            .unwrap_or(120);
        let d = &displays[0];
        Executor {
            policy: Policy::load(),
            table: Vec::new(),
            view: View::for_display(d.index, d.bounds, d.native, max_edge),
            woken: HashSet::new(),
            passes: HashMap::new(),
            looked: None,
            windows: HashMap::new(),
            gate_timeout: Duration::from_secs(gate_secs),
            max_edge,
            hide_text: false,
            aimed: false,
            asked: false,
            exhaust: Exhaust::load(),
            domains: HashMap::new(),
            hooks,
        }
    }

    fn aim(&mut self, hint: ActionHint) -> Result<(), String> {
        self.hooks.before_action(&hint)?;
        self.aimed = true;
        Ok(())
    }

    fn may_act(&mut self, done: &str) -> Result<(), String> {
        may_act(self.hooks.as_mut(), done)
    }

    /// Runs one tool and writes one line to the audit log.
    pub fn call(&mut self, tool: &str, args: &Value) -> Output {
        let started = Instant::now();
        self.hide_text = false;
        self.aimed = false;
        self.hooks.on_call_start(tool, args);
        let result = self.dispatch(tool, args);
        let mut out = match result {
            Ok(o) => o,
            Err(e) => Output { text: e, image: None, is_error: true },
        };
        let elapsed_ms = started.elapsed().as_millis() as u64;
        self.hooks.on_call_end(tool, args, &mut out, elapsed_ms, self.hide_text, self.aimed);
        state::audit(json!({
            "event": "tool",
            "tool": tool,
            "args": state::for_the_log(args),
            "ok": !out.is_error,
            "result": out.text.chars().take(240).collect::<String>(),
            "ms": elapsed_ms,
        }));
        out
    }

    fn dispatch(&mut self, tool: &str, args: &Value) -> Result<Output, String> {
        if state::stopped() {
            return Err(STOPPED.into());
        }
        self.hooks.before_dispatch(tool, args)?;
        if state::stopped() {
            return Err(STOPPED.into());
        }
        match tool {
            "run" => self.run_chain(args),
            _ => self.dispatch_primitive(tool, args),
        }
    }

    fn dispatch_primitive(&mut self, tool: &str, args: &Value) -> Result<Output, String> {
        match tool {
            "see" => self.see(args),
            "click" => self.click(args),
            "type" => self.type_text(args),
            "key" => self.key(args),
            "scroll" => self.scroll(args),
            "drag" => self.drag(args),
            "app" => self.app(args),
            "wait" => self.wait_for(args),
            "confirm" => self.confirm(args),
            // Not in the tool list. For `waldo call inspect`, when a control
            // does not show up the way you expect.
            "inspect" => self.inspect(args),
            other => Err(format!("there is no tool named \"{other}\"")),
        }
    }

    /// Checks that hold before any click, key press, or drag.
    fn ready(&mut self) -> Result<(), String> {
        self.clear_to_act()?;
        if !ax::trusted() {
            return Err(ax::error_text(crate::ffi::kAXErrorAPIDisabled));
        }
        Ok(())
    }

    /// Checks that hold before any act at all, opening an app included.
    fn clear_to_act(&mut self) -> Result<(), String> {
        if let Err(e) = &self.policy {
            return Err(format!("The gate policy is broken, so nothing will run. {e}"));
        }
        if gate::pending() {
            return Err("A question is on screen for the user. Wait for their answer.".into());
        }
        unlocked(screen::locked())?;
        let (cx, cy) = input::cursor();
        if state::zone_on(Zone::Corner) && (0.0..=3.0).contains(&cx) && (0.0..=3.0).contains(&cy) {
            state::stop("the pointer is in the top-left corner");
            return Err(STOPPED.into());
        }
        if state::zone_on(Zone::Edge) && in_right_edge(cx, cy) {
            state::stop("the pointer is at the right edge");
            return Err(STOPPED.into());
        }
        Ok(())
    }

    fn app_arg(&self, args: &Value) -> Result<Option<AppInfo>, String> {
        match s(args, "app") {
            None => Ok(None),
            Some(q) => apps::find(q)?.into_iter().next().map(Some).ok_or_else(|| {
                format!("no running app matches \"{q}\". Open it with the app tool first.")
            }),
        }
    }

    fn front_or_last(&self) -> Option<AppInfo> {
        let front = apps::frontmost();
        if let Some(a) = &front {
            if !a.name.starts_with("waldo-") {
                return front;
            }
        }
        if let Some(last) = self.exhaust.last_app() {
            if let Ok(found) = apps::find(last) {
                if let Some(a) = found.into_iter().next() {
                    return Some(a);
                }
            }
        }
        front
    }

    /// The app to read when none is named. When nothing says which app has the
    /// keyboard, or a Waldo helper has it, the top window decides. This is
    /// for looking only: keys and typing need to know for sure.
    fn front_to_look_at(&self) -> Option<AppInfo> {
        self.front_or_last()
            .filter(|a| !a.name.starts_with("waldo-"))
            .or_else(|| screen::top_app(&screen::windows()).and_then(apps::resolve))
    }

    fn domain_for(&self, app: &AppInfo) -> String {
        self.domains.get(&app.pid).cloned().unwrap_or_else(|| "*".into())
    }

    fn target_app(&self, args: &Value) -> Result<AppInfo, String> {
        match self.app_arg(args)? {
            Some(a) => Ok(a),
            None => self.front_or_last().ok_or_else(|| "could not tell which app is in front".into()),
        }
    }

    fn app_element(&mut self, app: &AppInfo) -> Element {
        let el = Element::app(app.pid);
        el.set_timeout(1.5);
        if self.woken.insert(app.pid) {
            // Electron honours the first flag. Chromium browsers need the second.
            ax::wake_with(&el, ax::WakeFlag::Manual);
            if is_browser(&app.bundle) {
                ax::wake_with(&el, ax::WakeFlag::Enhanced);
                sleep(Duration::from_millis(250));
            }
        }
        el
    }

    /// The window to read, plus any menu that is open right now.
    fn roots(&mut self, app: &AppInfo, with_menubar: bool) -> (Option<Element>, Vec<Element>) {
        let app_el = self.app_element(app);
        let win = ax::focus_window(&app_el);
        let mut roots: Vec<Element> = win.iter().cloned().collect();
        // A context menu hangs off the app, not off a window.
        for child in app_el.elements("AXChildren") {
            if child.text("AXRole").as_deref() == Some("AXMenu") {
                roots.push(child);
            }
        }
        if let Some(bar) = app_el.element("AXMenuBar") {
            for item in bar.elements("AXChildren") {
                if item.flag("AXSelected") == Some(true) {
                    roots.extend(item.elements("AXChildren"));
                }
            }
            if with_menubar {
                roots.push(bar);
            }
        }
        (win, roots)
    }

    fn walk_app(&mut self, app: &AppInfo, with_menubar: bool) -> (Option<Element>, ax::Walk) {
        let mut found = self.walk_once(app, with_menubar);
        // A browser builds the tree of a page the first time it is asked.
        // The first answer can hold the toolbar and nothing of the page.
        if is_browser(&app.bundle) {
            for _ in 0..3 {
                if found.1.url.is_some() || found.0.is_none() {
                    break;
                }
                sleep(Duration::from_millis(350));
                found = self.walk_once(app, with_menubar);
            }
        }
        if let Some(u) = &found.1.url {
            let dom = exhaust::extract_domain(Some(u));
            if dom != "*" {
                self.domains.insert(app.pid, dom);
            }
        }
        found
    }

    fn walk_once(&mut self, app: &AppInfo, with_menubar: bool) -> (Option<Element>, ax::Walk) {
        let (win, roots) = self.roots(app, with_menubar);
        let mut all = ax::Walk {
            nodes: Vec::new(),
            visited: 0,
            truncated: false,
            url: None,
            elapsed: Duration::ZERO,
        };
        let started = Instant::now();
        for (i, root) in roots.iter().enumerate() {
            // Only the window is clipped. Menus may hang outside it.
            let clip = if i == 0 { win.as_ref().and_then(|w| w.frame()) } else { None };
            let left = Duration::from_millis(2500).saturating_sub(started.elapsed());
            let w = ax::walk(root, &WalkOpts { clip, budget: left, ..Default::default() });
            all.visited += w.visited;
            all.truncated |= w.truncated;
            all.url = all.url.or(w.url);
            all.nodes.extend(w.nodes);
        }
        all.elapsed = started.elapsed();
        (win, all)
    }

    /// Window title and web address of an app, for the gate rules.
    fn context(&mut self, app: &AppInfo) -> (String, String) {
        let app_el = self.app_element(app);
        match ax::focus_window(&app_el) {
            Some(win) => self.context_of(app, &win),
            None => (String::new(), String::new()),
        }
    }

    fn context_of(&mut self, app: &AppInfo, win: &Element) -> (String, String) {
        let title = win.text("AXTitle").unwrap_or_default();
        let mut url = win.text("AXDocument").filter(|d| d.contains("://")).unwrap_or_default();
        if (url.is_empty() || url.starts_with("file:")) && is_browser(&app.bundle) {
            if let Some(u) = ax::find_url(win, 400) {
                url = u;
            }
        }
        let dom = exhaust::extract_domain(Some(&url));
        if dom != "*" {
            self.domains.insert(app.pid, dom);
        }
        (title, url)
    }

    fn act(&mut self, verb: &str, app: &AppInfo) -> Act {
        let (window, url) = self.context(app);
        Act {
            verb: verb.into(),
            app_name: app.name.clone(),
            app_bundle: app.bundle.clone(),
            window,
            url,
            ..Default::default()
        }
    }

    /// An act of the keyboard, with what has the focus.
    fn keyed(&mut self, verb: &str, app: &AppInfo, focus: &Focus) -> Result<Act, String> {
        if focus.waldo {
            return Err(gate::WALDO_IS_OFF_LIMITS.into());
        }
        let mut act = match &focus.el {
            Some(el) => self.act_on(verb, app, el),
            None => self.act(verb, app),
        };
        act.focus_role = focus.short.clone();
        act.focus_terminal = focus.terminal;
        act.editing = focus.editing;
        Ok(act)
    }

    /// One key press, with what it presses. Return and Space press the control
    /// that has the focus. Return in a field presses the window's default
    /// button, or the button of the web form around the field.
    fn chord_act(&mut self, app: &AppInfo, focus: &Focus, chord: &str) -> Result<Act, String> {
        let mut act = self.keyed("key", app, focus)?;
        act.chord = Some(chord.to_string());
        let (space, ret) = (chord.ends_with("space"), chord.ends_with("return"));
        if !space && !ret {
            return Ok(act);
        }
        if let Some(el) = focus.el.as_ref().filter(|_| ax::press_by_point(&focus.short) && focus.short != "combobox") {
            let name = ax::name_of(el);
            act.unlabelled = name.is_empty();
            act.labels.push(Labeled { label: name, control: true });
        }
        if ret {
            let mut buttons = self.default_button(app);
            if buttons.is_empty() && gate::takes_text(&focus.short) && focus.short != "textarea" {
                let around = focus.el.as_ref().map(ax::form_buttons).unwrap_or_default();
                buttons.extend(around.into_iter().map(|label| Labeled { label, control: true }));
            }
            act.labels.extend(buttons);
        }
        Ok(act)
    }

    fn hit(&self, act: &Act) -> Option<Hit> {
        self.policy.as_ref().ok().and_then(|p| gate::evaluate(p, act))
    }

    /// The same, for an act on one element: the window and the page are the
    /// ones that hold it, not the ones in front.
    fn act_on(&mut self, verb: &str, app: &AppInfo, el: &Element) -> Act {
        let mut act = match el.element("AXWindow") {
            Some(win) => {
                let (window, url) = self.context_of(app, &win);
                Act { verb: verb.into(), app_name: app.name.clone(), app_bundle: app.bundle.clone(), window, url, ..Default::default() }
            }
            None => self.act(verb, app),
        };
        // An address can come back with another fragment for the same page.
        let page = |u: &str| u.split(['?', '#']).next().unwrap_or("").trim_end_matches('/').to_string();
        if let Some(part) = ax::page_url(el).filter(|u| page(u) != page(&act.url)) {
            if act.url.is_empty() {
                act.url = part;
            } else {
                act.frame = part;
            }
        }
        act
    }

    /// A click on an element, with every label that says what it does.
    fn click_act(&mut self, app: &AppInfo, el: &Element, own: &str, actionable: bool, button: Button) -> Act {
        let mut act = self.act_on("click", app, el);
        // A middle click pastes in a terminal.
        if button == Button::Middle {
            act.labels.push(Labeled { label: "Paste".into(), control: true });
        }
        let (chain, in_control) = ax::label_chain(el);
        let control = in_control || actionable;
        act.unlabelled = control && chain.is_empty() && own.is_empty();
        act.labels.extend(chain.into_iter().map(|label| Labeled { label, control }));
        if !own.is_empty() {
            act.labels.push(Labeled { label: own.into(), control });
        }
        act
    }

    /// A click that puts the focus on what is at a point. On a button it is a
    /// click like any other, so its labels count.
    fn focus_act(&mut self, app: &AppInfo, hit: Option<&Element>) -> Act {
        let Some(h) = hit else { return self.act("focus", app) };
        let mut act = self.act_on("focus", app, h);
        act.labels = pressed_labels(h);
        act
    }

    /// Looks again at a point right before the pointer goes down there.
    fn still_there(&mut self, before: &Act, x: f64, y: f64, button: Button) -> Result<(), String> {
        if waldo_at(x, y) {
            return Err(gate::WALDO_IS_OFF_LIMITS.into());
        }
        let Some(hit) = Element::at_point(x, y) else {
            // Some apps draw what the accessibility API cannot see. A yes was
            // for something that could be named, so that has to be there still.
            return if before.labels.is_empty() || !self.would_stop(before) { Ok(()) } else { Err(gate::IT_MOVED.into()) };
        };
        let Some(app) = hit.pid().and_then(apps::resolve).or_else(apps::frontmost) else { return Err(gate::IT_MOVED.into()) };
        let now = self.click_act(&app, &hit, "", false, button);
        let policy = self.policy.as_ref().map_err(|e| e.clone())?;
        gate::still_holds(policy, before, &now)
    }

    /// Stops for the person when a hard stop applies. `what` is one plain
    /// sentence that says what is about to happen. In bypass permissions mode
    /// the gate still logs the hit and lets the act through without asking.
    fn pass_gate(&mut self, act: &Act, what: &str) -> Result<Ticket, String> {
        self.pass_gate_showing(act, what, "")
    }

    /// The gate for one part of a longer act. `okay` holds what the person has
    /// said yes to in this call, so one call never asks the same thing twice.
    fn pass_once(&mut self, act: &Act, what: &str, shown: &str, okay: &mut Vec<Hit>) -> Result<Ticket, String> {
        self.asked = false;
        let hit = self.hit(act);
        if hit.as_ref().is_some_and(|h| okay.contains(h)) {
            let policy = self.policy.as_ref().map_err(|e| e.clone())?;
            return gate::admit(policy, act, |_| Ok(()));
        }
        let t = self.pass_gate_showing(act, what, shown)?;
        okay.extend(hit);
        Ok(t)
    }

    /// `shown` is the text for a terminal. The person sees it. No file keeps it.
    fn pass_gate_showing(&mut self, act: &Act, what: &str, shown: &str) -> Result<Ticket, String> {
        self.asked = false;
        let asked = &mut self.asked;
        let policy = self.policy.as_ref().map_err(|e| e.clone())?;
        let passes = &mut self.passes;
        let windows = &mut self.windows;
        let hooks = self.hooks.as_mut();
        let timeout = self.gate_timeout;
        let bypass = state::bypassed();
        gate::admit(policy, act, |hit| {
            if bypass {
                state::audit(json!({
                    "event": "gate",
                    "gate": hit.gate.id(),
                    "summary": what,
                    "place": hit.place,
                    "why": hit.why,
                    "answer": "bypass",
                }));
                return Ok(());
            }
            let now = Instant::now();
            let shown = if matches!(hit.rule, Rule::Terminal | Rule::Open) { shown } else { "" };
            let here = Spot::of(act);
            let given = passes.get(&hit.gate).is_some_and(|(until, at)| now < *until && at.contains(&here));
            if given && !matches!(hit.rule, Rule::Terminal | Rule::Open) {
                passes.remove(&hit.gate);
                state::audit(json!({ "event": "gate", "gate": hit.gate.id(), "answer": "confirmed earlier", "summary": what }));
                return Ok(());
            }
            if let Some(place) = &hit.place {
                if windows.get(&(hit.gate, place.clone())).is_some_and(|until| now < *until) {
                    return Ok(());
                }
            }
            *asked = true;
            // What is about to happen, where, and why it stops. No more: a
            // person who has to read a page says yes to everything.
            let mut summary = format!("{what}\n");
            if !act.app_name.is_empty() {
                summary.push_str(&format!("\nApp: {}", act.app_name));
            }
            if !act.frame.is_empty() {
                summary.push_str(&format!("\nPage: {}, inside {}", ax::clean(&act.frame, 100), gate::host_of(&act.url)));
            } else if !act.url.is_empty() {
                summary.push_str(&format!("\nPage: {}", ax::clean(&act.url, 100)));
            } else if !act.window.is_empty() {
                summary.push_str(&format!("\nWindow: {}", ax::clean(&act.window, 80)));
            }
            summary.push_str(&format!("\nWhy: {}.", hit.why));
            match gate::ask_showing(hit.gate, &summary, shown, hit.place.as_deref(), timeout, hooks) {
                Answer::Once => Ok(()),
                Answer::Minutes(m) => {
                    if let Some(place) = hit.place {
                        windows.insert((hit.gate, place), now + Duration::from_secs(m * 60));
                    }
                    Ok(())
                }
                Answer::Deny => Err(format!(
                    "The user did not approve this. It is a hard stop: {}. {DENIED}",
                    hit.gate.title()
                )),
                Answer::Stop => Err(STOPPED.into()),
            }
        })
    }

    /// Brings an app to the front and checks that it got there. Tries the
    /// accessibility API, then AppKit, then LaunchServices.
    fn bring_front(&mut self, t: &Ticket, app: &AppInfo) -> Result<&'static str, String> {
        let ways: Vec<Way> = vec![
            ("accessibility", Duration::from_millis(250), Box::new(|| apps::raise_ax(t, app))),
            ("AppKit", Duration::from_millis(600), Box::new(|| apps::raise_appkit(t, app))),
            ("LaunchServices", Duration::from_millis(1200), Box::new(|| apps::raise_launch_services(t, app))),
        ];
        match verify::ladder(ways, || apps::front_is(app.pid)) {
            Outcome::Done { by, .. } => {
                sleep(Duration::from_millis(60));
                Ok(by)
            }
            Outcome::NoEffect { tried } => Err(format!(
                "could not bring {} to the front. Tried {}; another app kept the focus.",
                app.name,
                tried.join(", ")
            )),
            Outcome::Unobservable { why, .. } => {
                Err(format!("asked {} to come to the front, but could not confirm it: {why}.", app.name))
            }
        }
    }

    /// A fingerprint of what a person would see in the app's front window.
    /// Two equal fingerprints mean nothing visible changed.
    fn digest(&mut self, app: &AppInfo, target: Option<&Element>) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let app_el = Element::app(app.pid);
        app_el.elements("AXWindows").len().hash(&mut h);
        if let Some(w) = ax::focus_window(&app_el) {
            w.text("AXTitle").hash(&mut h);
            let opts = WalkOpts { max_visited: 400, max_depth: 25, budget: Duration::from_millis(150), clip: None };
            for n in ax::walk(&w, &opts).nodes {
                (&n.role, &n.label, &n.value, n.enabled, n.selected, n.focused).hash(&mut h);
            }
        }
        if let Some(t) = target {
            t.text("AXValue").hash(&mut h);
        }
        ax::focused_element().map(|f| f.hash()).hash(&mut h);
        h.finish()
    }

    /// Waits up to half a second for the fingerprint to move.
    fn changed(&mut self, app: &AppInfo, target: Option<&Element>, before: u64) -> bool {
        for wait in [90u64, 160, 250] {
            sleep(Duration::from_millis(wait));
            if self.digest(app, target) != before {
                return true;
            }
        }
        false
    }

    fn change_note(&mut self, app: &AppInfo, target: Option<&Element>, before: u64) -> &'static str {
        if self.changed(app, target, before) {
            "Verified: the window changed."
        } else {
            "No change was seen within half a second. Call see to check."
        }
    }

    /// True when an act would stop at a hard stop. A press that passed one is
    /// never repeated, so a fallback can never pay or send twice.
    fn would_stop(&self, act: &Act) -> bool {
        self.policy.as_ref().map(|p| gate::evaluate(p, act).is_some()).unwrap_or(true)
    }

    // ---- see ----------------------------------------------------------

    fn see(&mut self, args: &Value) -> Result<Output, String> {
        let want_shot = b(args, "screenshot", true);
        let want_tree = b(args, "elements", true);
        let filter = s(args, "filter").map(str::to_lowercase);
        // Lean by default: the screenshot leads, and the list holds what is
        // in view, up to 40. max or filter asks for more, scrolled away too.
        let lean = n(args, "max").is_none() && filter.is_none();
        let max = n(args, "max").map(|v| v as usize).unwrap_or(LEAN_MAX).clamp(1, 600);
        let front = apps::frontmost();
        let app = match self.app_arg(args)? {
            Some(a) => a,
            None => self.front_to_look_at().ok_or("could not tell which app is in front")?,
        };
        self.exhaust.record_app(&app.name);
        self.looked = Some(app.pid);
        let trusted = ax::trusted();
        let (win, walk) = if trusted && want_tree {
            self.walk_app(&app, b(args, "menubar", false))
        } else if trusted {
            let app_el = self.app_element(&app);
            (ax::focus_window(&app_el), ax::Walk { nodes: vec![], visited: 0, truncated: false, url: None, elapsed: Duration::ZERO })
        } else {
            (None, ax::Walk { nodes: vec![], visited: 0, truncated: false, url: None, elapsed: Duration::ZERO })
        };
        let win_frame = win.as_ref().and_then(|w| w.frame());
        let win_title = win.as_ref().and_then(|w| w.text("AXTitle")).unwrap_or_default();

        let displays = screen::displays();
        let disp = match n(args, "display") {
            Some(v) => displays
                .get((v as usize).saturating_sub(1))
                .cloned()
                .ok_or(format!("there is no display {v}. There are {}.", displays.len()))?,
            None => match win_frame {
                Some(f) => screen::display_at(&displays, f.center().0, f.center().1),
                None => displays[0].clone(),
            },
        };
        self.view = View::for_display(disp.index, disp.bounds, disp.native, self.max_edge);
        let view = self.view;

        if let Some(z) = args.get("zoom").and_then(Value::as_array) {
            let v: Vec<f64> = z.iter().filter_map(Value::as_f64).collect();
            if v.len() != 4 || v[2] < 4.0 || v[3] < 4.0 {
                return Err("zoom takes [x, y, width, height] in image pixels".into());
            }
            let (gx, gy) = view.to_screen(v[0], v[1]);
            let rect = Rect { x: gx, y: gy, w: v[2] / view.scale, h: v[3] / view.scale };
            let (jpeg, w, h) = screen::capture_region_with(
                rect,
                disp.native,
                self.max_edge,
                &state::tmp_dir(),
                self.hooks.as_mut(),
            )?;
            return Ok(Output {
                text: format!(
                    "Close-up of {},{} {}x{}, shown at {w}x{h}. It is for reading only. \
                     Positions for click still come from the full view.",
                    v[0] as i64, v[1] as i64, v[2] as i64, v[3] as i64
                ),
                image: Some(jpeg),
                is_error: false,
            });
        }

        let mut out = String::new();
        if let Some(f) = &front {
            out.push_str(&format!("front app: {} ({})\n", f.name, f.bundle));
            if f.pid != app.pid {
                out.push_str(&format!("reading: {} ({}), which is not in front\n", app.name, app.bundle));
            }
        }
        if !win_title.is_empty() {
            out.push_str(&format!("window: {}\n", quote(&ax::clean(&win_title, 100))));
        }
        if let Some(u) = &walk.url {
            out.push_str(&format!("page: {}\n", ax::clean(u, 160)));
        }
        out.push_str(&format!(
            "display {} of {}: image {}x{}. Every x,y below is a pixel in this image.\n",
            disp.index,
            displays.len(),
            view.img_w,
            view.img_h
        ));

        let at = |f: &Rect| -> String {
            let (cx, cy) = f.center();
            let (ix, iy) = view.to_image(cx, cy);
            format!(
                "@{},{} {}x{}",
                ix.round() as i64,
                iy.round() as i64,
                view.len_to_image(f.w).round() as i64,
                view.len_to_image(f.h).round() as i64
            )
        };

        let wins: Vec<screen::WindowInfo> =
            screen::windows_excluding(self.hooks.ignore_window_owner())
                .into_iter()
                .filter(|w| {
                    let big = w.frame.w >= 60.0 && w.frame.h >= 40.0;
                    big && (0..25).contains(&w.layer) && w.frame.intersects(&disp.bounds)
                })
                .collect();
        if !wins.is_empty() {
            out.push_str("windows on this display, front to back:\n");
            for w in wins.iter().take(10) {
                let title = if w.title.is_empty() { String::new() } else { format!(" {}", quote(&ax::clean(&w.title, 60))) };
                out.push_str(&format!("  {}{} {}\n", w.app, title, at(&w.frame)));
            }
            if wins.len() > 10 {
                out.push_str(&format!("  and {} more\n", wins.len() - 10));
            }
        }

        if !trusted {
            out.push_str("elements: none. ");
            out.push_str(&ax::error_text(crate::ffi::kAXErrorAPIDisabled));
            out.push('\n');
        } else if want_tree {
            let matches = |node: &Node| match &filter {
                None => true,
                Some(f) => {
                    node.label.to_lowercase().contains(f)
                        || node.short.contains(f.as_str())
                        || node.value.as_deref().is_some_and(|v| v.to_lowercase().contains(f))
                }
            };
            let pool: Vec<usize> = (0..walk.nodes.len()).filter(|&i| matches(&walk.nodes[i])).collect();
            let total = pool.len();
            let domain = self.domain_for(&app);
            // When the list is too long, keep verified controls from exhaust
            // first, then other controls in view, then text in view, then
            // what is scrolled away.
            let rank = |i: usize| -> u8 {
                let node = &walk.nodes[i];
                let known = node.actionable
                    && self
                        .exhaust
                        .control_hits(&app.name, &domain, node.short, &node.label)
                        > 0;
                match (in_view(&node.frame), node.actionable, known) {
                    (true, true, true) => 0,
                    (true, true, false) => 1,
                    (true, false, _) => 2,
                    (false, true, true) => 3,
                    (false, true, false) => 4,
                    (false, false, _) => 5,
                }
            };
            let ranks: Vec<u8> = pool.iter().map(|&i| rank(i)).collect();
            let picked: Vec<usize> = pick(&ranks, max, if lean { 3 } else { 6 }).into_iter().map(|k| pool[k]).collect();
            self.table = picked.iter().map(|&i| walk.nodes[i].clone()).collect();

            let mut head = format!("elements in {}: {} shown", app.name, self.table.len());
            if total > self.table.len() {
                head.push_str(&format!(" of {total}"));
                head.push_str(if lean {
                    ", in view only. Pass max for more, scrolled away too, or filter to find one"
                } else {
                    ". Pass filter or a larger max to see the rest"
                });
            }
            if walk.truncated {
                head.push_str(". The tree was too large to read in full");
            }
            out.push_str(&head);
            out.push_str(".\n");
            for (i, node) in self.table.iter().enumerate() {
                let mut line = format!("{} {} {}", i + 1, node.short, quote(&node.label));
                if let Some(v) = &node.value {
                    line.push_str(&format!(" ={}", quote(v)));
                }
                line.push(' ');
                if in_view(&node.frame) {
                    line.push_str(&at(&node.frame));
                } else {
                    line.push_str("scrolled out of view");
                }
                if !node.enabled {
                    line.push_str(" disabled");
                }
                if node.focused {
                    line.push_str(" focused");
                }
                if node.selected {
                    line.push_str(" selected");
                }
                out.push_str(&line);
                out.push('\n');
            }
        }

        let mut image = None;
        if want_shot {
            match screen::capture_display_with(
                &disp,
                view.img_w,
                view.img_h,
                &state::tmp_dir(),
                self.hooks.as_mut(),
            ) {
                Ok(jpeg) => image = Some(jpeg),
                Err(e) => out.push_str(&format!("screenshot: none. {e}\n")),
            }
        }
        Ok(Output { text: out, image, is_error: false })
    }

    // ---- targets ------------------------------------------------------

    fn has_target(args: &Value) -> bool {
        args.get("id").is_some()
            || s(args, "label").is_some()
            || s(args, "role").is_some()
            || (n(args, "x").is_some() && n(args, "y").is_some())
    }

    fn resolve(&mut self, args: &Value) -> Result<Target, String> {
        if let Some(id) = n(args, "id") {
            let i = id as usize;
            let node = i
                .checked_sub(1)
                .and_then(|i| self.table.get(i))
                .ok_or(format!("there is no element {i} in the last see. Call see again."))?;
            let pid = node.el.pid().ok_or("that element no longer exists. Call see again.")?;
            return Ok(Target::Node {
                el: node.el.clone(),
                short: node.short.to_string(),
                label: node.label.clone(),
                actionable: node.actionable,
                pid,
            });
        }
        if let Some(label) = s(args, "label") {
            return self.find_label(args, label);
        }
        // A role alone is enough when the window has one such thing, such
        // as the one text area of a note that has no label.
        if s(args, "role").is_some() && n(args, "x").is_none() {
            return self.find_label(args, "");
        }
        match (n(args, "x"), n(args, "y")) {
            (Some(ix), Some(iy)) => {
                let (x, y) = self.view.to_screen(ix, iy);
                Ok(Target::Point { x, y })
            }
            _ => Err("say what to act on: id, label, or x and y".into()),
        }
    }

    fn find_label(&mut self, args: &Value, label: &str) -> Result<Target, String> {
        let app = self.target_app(args)?;
        let role = s(args, "role").map(str::to_lowercase);
        let (_, walk) = self.walk_app(&app, true);
        let want = label.to_lowercase();
        let role_ok = |node: &Node| role.as_deref().map(|r| node.short == r).unwrap_or(true);
        let exact: Vec<&Node> = walk
            .nodes
            .iter()
            .filter(|x| role_ok(x) && (want.is_empty() || x.label.to_lowercase() == want))
            .collect();
        let mut found = if exact.is_empty() {
            walk.nodes.iter().filter(|x| role_ok(x) && x.label.to_lowercase().contains(&want)).collect()
        } else {
            exact
        };
        if found.len() > 1 {
            let usable: Vec<&Node> = found.iter().copied().filter(|x| x.actionable && x.enabled).collect();
            if !usable.is_empty() {
                found = usable;
            }
        }
        match found.len() {
            0 if label.is_empty() => Err(format!(
                "{} has no {} in its window. Call see to read what is there.",
                app.name,
                role.as_deref().unwrap_or("such element")
            )),
            0 => Err(format!("nothing in {} is labelled {}. Call see to read what is there.", app.name, quote(label))),
            1 => {
                let node = found[0];
                Ok(Target::Node {
                    el: node.el.clone(),
                    short: node.short.to_string(),
                    label: node.label.clone(),
                    actionable: node.actionable,
                    pid: app.pid,
                })
            }
            many => {
                let view = self.view;
                let mut msg = if label.is_empty() {
                    format!("{} has {many} things with that role. Call see and use an id. They are:", app.name)
                } else {
                    format!("{many} things in {} match {}. Call see and use an id. They are:", app.name, quote(label))
                };
                for node in found.iter().take(8) {
                    let (cx, cy) = node.frame.center();
                    let (ix, iy) = view.to_image(cx, cy);
                    msg.push_str(&format!("\n  {} {} @{},{}", node.short, quote(&node.label), ix.round() as i64, iy.round() as i64));
                }
                Err(msg)
            }
        }
    }

    fn describe_target(short: &str, label: &str) -> String {
        if label.is_empty() {
            format!("an unlabelled {short}")
        } else {
            format!("{short} {}", quote(label))
        }
    }

    // ---- click --------------------------------------------------------

    fn click(&mut self, args: &Value) -> Result<Output, String> {
        if let Some(ids) = args.get("ids").and_then(Value::as_array).filter(|a| !a.is_empty()) {
            let mut lines = Vec::with_capacity(ids.len());
            for id_val in ids {
                let mut step_args = args.clone();
                if let Some(obj) = step_args.as_object_mut() {
                    obj.remove("ids");
                    obj.remove("labels");
                    obj.insert("id".into(), id_val.clone());
                }
                if state::stopped() {
                    return Err(STOPPED.into());
                }
                self.hooks.before_dispatch("click", &step_args)?;
                if state::stopped() {
                    return Err(STOPPED.into());
                }
                let out = self.click_one(&step_args)?;
                lines.push(out.text);
            }
            return done(lines.join("\n"));
        }
        if let Some(labels) = args.get("labels").and_then(Value::as_array).filter(|a| !a.is_empty()) {
            let mut lines = Vec::with_capacity(labels.len());
            for label_val in labels {
                let mut step_args = args.clone();
                if let Some(obj) = step_args.as_object_mut() {
                    obj.remove("ids");
                    obj.remove("labels");
                    obj.insert("label".into(), label_val.clone());
                }
                if state::stopped() {
                    return Err(STOPPED.into());
                }
                self.hooks.before_dispatch("click", &step_args)?;
                if state::stopped() {
                    return Err(STOPPED.into());
                }
                let out = self.click_one(&step_args)?;
                lines.push(out.text);
            }
            return done(lines.join("\n"));
        }
        self.click_one(args)
    }

    fn click_one(&mut self, args: &Value) -> Result<Output, String> {
        self.ready()?;
        let button = match s(args, "button").unwrap_or("left") {
            "left" => Button::Left,
            "right" => Button::Right,
            "middle" => Button::Middle,
            other => return Err(format!("unknown button \"{other}\"")),
        };
        let count = n(args, "count").map(|v| v as u32).unwrap_or(1).clamp(1, 3);
        let mods: Vec<String> = args
            .get("modifiers")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        let flags = input::modifier_flags(&mods)?;
        let force_mouse = b(args, "mouse", false);

        match self.resolve(args)? {
            Target::Node { el, short, label, actionable, pid } => {
                let app = apps::resolve(pid).ok_or("the app of that element is gone. Call see again.")?;
                if let Some(id_num) = n(args, "id") {
                    if let Some(q) = s(args, "app") {
                        if !apps::matches(&app, q) {
                            return Err(format!(
                                "element {} belongs to {}, not {q}. Nothing was clicked.",
                                id_num as usize, app.name
                            ));
                        }
                    }
                }
                let act = self.click_act(&app, &el, &label, actionable, button);
                let what = Self::describe_target(&short, &label);
                let gated = self.would_stop(&act);
                let t = self.pass_gate(&act, &format!("Click {what}."))?;
                self.aim(
                    ActionHint::new(ActionKind::Press, format!("Pressing {what}"))
                        .on(on_screen(el.frame())),
                )?;
                // The question can wait two minutes, and the hand takes a
                // moment to get there. The label is read again, fresh.
                let now = self.click_act(&app, &el, &ax::name_of(&el), actionable, button);
                gate::still_holds(self.policy.as_ref().map_err(|e| e.clone())?, &act, &now)?;

                // Press through accessibility first. If the press changes
                // nothing, click with the pointer in this same call, unless the
                // act passed a hard stop: that is never done twice.
                let plain = button == Button::Left && count == 1 && flags == 0 && !force_mouse;
                let mut fallback = "";
                let mut so_far = "0 clicks";
                if plain && el.actions().iter().any(|a| a == "AXPress") {
                    let before = self.digest(&app, Some(&el));
                    self.may_act(so_far)?;
                    so_far = "one press that was not seen to work";
                    if el.perform(&t, "AXPress").is_ok() {
                        if self.changed(&app, Some(&el), before) {
                            let dom = self.domain_for(&app);
                            self.exhaust.record_app(&app.name);
                            self.exhaust.record_control(&app.name, &dom, &short, &label);
                            return done(format!("Pressed {what} in {}. Verified: the window changed.", app.name));
                        }
                        if gated {
                            return done(format!(
                                "Pressed {what} in {}. No change was seen within half a second. It was not pressed again, because it passed a hard stop. Call see to check.",
                                app.name
                            ));
                        }
                        fallback = "The press changed nothing, so it was clicked with the pointer. ";
                    }
                }
                self.bring_front(&t, &app)?;
                let mut frame = el.frame().ok_or("that element no longer exists. Call see again.")?;
                if !in_view(&frame) {
                    let _ = el.perform(&t, "AXScrollToVisible");
                    sleep(Duration::from_millis(250));
                    frame = el.frame().unwrap_or(frame);
                    if !in_view(&frame) {
                        return Err(format!("{what} is scrolled out of view. Scroll to it, call see, and try again."));
                    }
                }
                let (x, y) = frame.center();
                if let Some(owner) = Element::at_point(x, y).and_then(|h| h.pid()) {
                    if owner != pid {
                        let name = apps::resolve(owner).map(|a| a.name).unwrap_or_else(|| "another app".into());
                        return Err(format!("{what} is covered by a window of {name}. Nothing was clicked."));
                    }
                }
                let before = self.digest(&app, Some(&el));
                // Up to half a second has gone by since the check.
                if el.frame().is_none_or(|f| !f.contains(x, y)) {
                    return Err(gate::IT_MOVED.into());
                }
                self.still_there(&act, x, y, button)?;
                self.may_act(so_far)?;
                input::click(&t, x, y, button, count, flags);
                let note = self.change_note(&app, Some(&el), before);
                if note.starts_with("Verified") {
                    let dom = self.domain_for(&app);
                    self.exhaust.record_app(&app.name);
                    self.exhaust.record_control(&app.name, &dom, &short, &label);
                }
                done(format!("{fallback}Clicked {what} in {} with the mouse. {note}", app.name))
            }
            Target::Point { x, y } => {
                if state::zone_on(Zone::Corner) && (0.0..=3.0).contains(&x) && (0.0..=3.0).contains(&y) {
                    return Err("that point is the stop corner. Pick another point.".into());
                }
                if state::zone_on(Zone::Edge) && in_right_edge(x, y) {
                    return Err("that point is on the right-edge stop zone. Pick another point.".into());
                }
                let hit = Element::at_point(x, y);
                let owner = hit.as_ref().and_then(|h| h.pid()).and_then(apps::resolve);
                let app = match owner {
                    Some(a) => a,
                    None => apps::frontmost().ok_or("could not tell which app is in front")?,
                };
                if let Some(q) = s(args, "app") {
                    if !apps::matches(&app, q) {
                        return Err(format!("that point is over {}, not {q}. Nothing was clicked.", app.name));
                    }
                }
                if waldo_at(x, y) {
                    return Err(gate::WALDO_IS_OFF_LIMITS.into());
                }
                let (act, what) = match &hit {
                    Some(h) => {
                        let (chain, _) = ax::label_chain(h);
                        let what = Self::describe_target(&h.describe().short, chain.first().map(String::as_str).unwrap_or(""));
                        (self.click_act(&app, h, "", false, button), what)
                    }
                    None => {
                        let mut act = self.act("click", &app);
                        if button == Button::Middle {
                            act.labels.push(Labeled { label: "Paste".into(), control: true });
                        }
                        (act, "a point".to_string())
                    }
                };
                let gated = self.would_stop(&act);
                let t = self.pass_gate(&act, &format!("Click {what}."))?;
                self.aim(ActionHint::new(ActionKind::Press, format!("Pressing {what}")).at(x, y))?;
                self.still_there(&act, x, y, button)?;

                // Point, then press: when the control under the point can be
                // pressed through accessibility, press it. The pointer stays
                // put and the app can stay in the background. The pointer is
                // the fallback, never after a hard stop.
                let plain = button == Button::Left && count == 1 && flags == 0 && !force_mouse;
                let mut fallback = "";
                let mut so_far = "0 clicks";
                if plain {
                    if let Some(ctl) = hit.as_ref().and_then(ax::pressable) {
                        let before = self.digest(&app, Some(&ctl));
                        self.may_act(so_far)?;
                        so_far = "one press that was not seen to work";
                        if ctl.perform(&t, "AXPress").is_ok() {
                            if self.changed(&app, Some(&ctl), before) {
                                return done(format!(
                                    "Pressed {what} in {} at that point, without moving the pointer. Verified: the window changed.",
                                    app.name
                                ));
                            }
                            if gated {
                                return done(format!(
                                    "Pressed {what} in {}. No change was seen within half a second. It was not pressed again, because it passed a hard stop. Call see to check.",
                                    app.name
                                ));
                            }
                            fallback = "The press changed nothing, so it was clicked with the pointer. ";
                        }
                    }
                }
                let before = self.digest(&app, hit.as_ref());
                self.still_there(&act, x, y, button)?;
                self.may_act(so_far)?;
                input::click(&t, x, y, button, count, flags);
                let note = self.change_note(&app, hit.as_ref(), before);
                done(format!("{fallback}Clicked {what} in {} with the mouse. {note}", app.name))
            }
        }
    }

    // ---- type ---------------------------------------------------------

    fn default_button(&mut self, app: &AppInfo) -> Vec<Labeled> {
        let app_el = self.app_element(app);
        ax::focus_window(&app_el)
            .and_then(|w| w.element("AXDefaultButton"))
            .map(|btn| btn.describe().label)
            .filter(|l| !l.is_empty())
            .map(|label| vec![Labeled { label, control: true }])
            .unwrap_or_default()
    }

    fn type_text(&mut self, args: &Value) -> Result<Output, String> {
        self.ready()?;
        let raw = args.get("text").and_then(Value::as_str).ok_or("text is required")?;
        let text = raw.replace("\r\n", "\n");
        let enter = b(args, "enter", false);
        let chars = text.chars().count();
        let typing_ms = (chars as u64 * 18).clamp(250, 4000);
        let mut aimed = false;

        let target = if Self::has_target(args) { Some(self.resolve(args)?) } else { None };
        let mut point_app: Option<AppInfo> = None;
        if let Some(Target::Node { pid, .. }) = &target {
            if let Some(id_num) = n(args, "id") {
                if let Some(q) = s(args, "app") {
                    if let Some(app) = apps::resolve(*pid) {
                        if !apps::matches(&app, q) {
                            return Err(format!(
                                "element {} belongs to {}, not {q}. Nothing was typed.",
                                id_num as usize, app.name
                            ));
                        }
                    }
                }
            }
        }
        if let Some(Target::Point { x, y }) = target {
            if state::zone_on(Zone::Corner) && (0.0..=3.0).contains(&x) && (0.0..=3.0).contains(&y) {
                return Err("that point is the stop corner. Pick another point.".into());
            }
            if state::zone_on(Zone::Edge) && in_right_edge(x, y) {
                return Err("that point is on the right-edge stop zone. Pick another point.".into());
            }
            let hit = Element::at_point(x, y);
            let owner = hit.as_ref().and_then(|h| h.pid()).and_then(apps::resolve);
            let app = match owner {
                Some(a) => a,
                None => apps::frontmost().ok_or("could not tell which app is in front")?,
            };
            if let Some(q) = s(args, "app") {
                if !apps::matches(&app, q) {
                    return Err(format!("that point is over {}, not {q}. Nothing was typed.", app.name));
                }
            }
            if waldo_at(x, y) {
                return Err(gate::WALDO_IS_OFF_LIMITS.into());
            }
            let act = self.focus_act(&app, hit.as_ref());
            let ft = self.pass_gate(&act, "Click at that point to type there.")?;
            self.aim(
                ActionHint::new(ActionKind::Type, format!("Typing {chars} characters"))
                    .at(x, y)
                    .ms(typing_ms),
            )?;
            aimed = true;
            let _ = self.bring_front(&ft, &app);
            let there = Element::at_point(x, y);
            let under = there.as_ref().and_then(|h| h.pid()).and_then(apps::resolve).unwrap_or_else(|| app.clone());
            let now = self.focus_act(&under, there.as_ref());
            gate::still_holds(self.policy.as_ref().map_err(|e| e.clone())?, &act, &now)?;
            self.may_act("0 characters")?;
            input::click(&ft, x, y, Button::Left, 1, 0);
            sleep(Duration::from_millis(80));
            point_app = Some(app);
        }

        // A direct set works in the background. When the field does not take
        // it (many web forms ignore it), type the text instead, in this call.
        let mut set_note = "";
        let mut want_set = b(args, "set", false);
        if args.get("set").is_none() && !enter && !b(args, "clear", false) {
            if let Some(Target::Node { short, label, pid, .. }) = &target {
                if let Some(app) = apps::resolve(*pid) {
                    let dom = self.domain_for(&app);
                    if self.exhaust.field(&app.name, &dom, short, label).and_then(|f| f.set_works) == Some(true) {
                        want_set = true;
                    }
                }
            }
        }
        if want_set {
            let Some(Target::Node { el, short, label, pid, .. }) = &target else {
                return Err("set needs an id or a label".into());
            };
            let app = apps::resolve(*pid).ok_or("the app of that element is gone. Call see again.")?;
            let mut act = self.act_on("type", &app, el);
            act.focus_role = short.clone();
            act.focus_terminal = says_terminal(&app, el, label);
            self.hide_text |= short == "securefield" || act.focus_terminal;
            let what = Self::describe_target(short, label);
            let t = self.pass_gate_showing(&act, &format!("Set the text of {what} ({chars} characters)."), &legible(&text))?;
            self.aim(
                ActionHint::new(ActionKind::Type, format!("Typing into {what}"))
                    .on(on_screen(el.frame()))
                    .ms(200),
            )?;
            aimed = true;
            el.set_text(&t, "AXValue", &text)?;
            let dom = self.domain_for(&app);
            match el.text("AXValue") {
                Some(v) if v == text => {
                    self.exhaust.record_app(&app.name);
                    self.exhaust.record_control(&app.name, &dom, short, label);
                    self.exhaust.record_field(&app.name, &dom, short, label, Some(true), None);
                    return done(format!("Set {what} in {} to {chars} characters. Verified: the field holds the new text.", app.name))
                }
                None => {
                    return done(format!("Set {what} in {} to {chars} characters. Could not read the field back to check.", app.name))
                }
                Some(_) => {
                    self.exhaust.record_field(&app.name, &dom, short, label, Some(false), None);
                    set_note = "The field did not take the direct value, so it was typed instead. ";
                }
            }
        }

        // With a target, put the focus on it and check it got there before
        // typing a single key.
        let mut focus_note = String::new();
        if let Some(Target::Node { el, pid, short, label, .. }) = &target {
            let app = apps::resolve(*pid).ok_or("the app of that element is gone. Call see again.")?;
            let what = Self::describe_target(short, label);
            let mut act = self.act_on("focus", &app, el);
            act.labels = vec![Labeled { label: label.clone(), control: ax::is_control(short) && !gate::takes_text(short) }];
            let ft = self.pass_gate(&act, &format!("Put the focus on {what}."))?;
            if !aimed {
                self.aim(
                    ActionHint::new(ActionKind::Type, format!("Typing into {what}"))
                        .on(on_screen(el.frame()))
                        .ms(typing_ms),
                )?;
                aimed = true;
            }
            self.bring_front(&ft, &app)?;
            let policy = self.policy.as_ref().map_err(|e| e.clone())?;
            let hooks = self.hooks.as_mut();
            let mut halted = None;
            let ways: Vec<Way> = vec![
                ("accessibility focus", Duration::from_millis(250), Box::new(|| el.set_flag(&ft, "AXFocused", true))),
                (
                    "a mouse click",
                    Duration::from_millis(400),
                    Box::new(|| {
                        let (x, y) = el.frame().ok_or("the element is gone")?.center();
                        // A page can slide a button over the field.
                        let mut now = act.clone();
                        now.labels.extend(Element::at_point(x, y).as_ref().map(pressed_labels).unwrap_or_default());
                        gate::still_holds(policy, &act, &now)?;
                        may_act(hooks, "0 characters").inspect_err(|e| halted = Some(e.clone()))?;
                        input::click(&ft, x, y, Button::Left, 1, 0);
                        Ok(())
                    }),
                ),
            ];
            let focused = verify::ladder(ways, || focus_on(el));
            if let Some(why) = halted {
                return Err(why);
            }
            match focused {
                Outcome::Done { by, .. } => focus_note = format!("Focus checked ({by}). "),
                Outcome::NoEffect { tried } => {
                    return Err(format!(
                        "could not put the focus on {what}. Tried {}. Nothing was typed.",
                        tried.join(", ")
                    ))
                }
                Outcome::Unobservable { why, .. } => {
                    return Err(format!("could not confirm the focus is on {what}: {why}. Nothing was typed."))
                }
            }
        }

        // Keys go to whatever app is in front. Check it is the one meant.
        let front = match apps::front() {
            Seen::Yes(a) => a,
            Seen::No => return Err("no app is in front. Nothing was typed.".into()),
            Seen::Unknown(why) => return Err(format!("could not tell which app is in front: {why}. Nothing was typed.")),
        };
        if let Some(Target::Node { pid, .. }) = &target {
            if front.pid != *pid {
                return Err(format!("{} took the focus before typing. Nothing was typed.", front.name));
            }
        } else if let Some(app) = &point_app {
            if front.pid != app.pid {
                return Err(format!("{} took the focus before typing. Nothing was typed.", front.name));
            }
        } else if let Some(q) = s(args, "app") {
            if !apps::matches(&front, q) {
                return Err(format!("{} is in front, not {q}. Nothing was typed.", front.name));
            }
        }

        let focus = focus_in(&front);
        let focused = focus.el.clone();
        self.hide_text |= focus.secret();
        let field = focus.name();
        let had = focused.as_ref().and_then(|f| f.text("AXValue")).map(|v| v.chars().count());
        let act = self.keyed("type", &front, &focus)?;
        let ret = if enter || text.contains('\n') { Some(self.chord_act(&front, &focus, "return")?) } else { None };

        // Text for a browser's address bar is an address. The address bar is a
        // field that is not inside the page. Return can come later, by itself.
        let mut act = act;
        if is_browser(&front.bundle) && focused.as_ref().is_some_and(|f| !ax::in_page(f)) {
            act.target = gate::typed_address(&text);
        }

        // The text and its Return are one act to the person, so when both stop
        // for the same reason they get one question.
        let mut okay: Vec<Hit> = Vec::new();
        let both = ret.as_ref().and_then(|r| self.hit(r)).filter(|r| self.hit(&act).is_some_and(|a| a.one_question(r)));
        let and_return = if both.is_some() { " and press Return" } else { "" };
        let shown = legible(&if enter { format!("{text}\n") } else { text.clone() });
        let t = self.pass_once(&act, &format!("Type {chars} characters into {field}{and_return}."), &shown, &mut okay)?;
        okay.extend(both);
        // A no to Return is a no to all of it, so this comes before any key.
        let mut asked = self.asked;
        if let Some(r) = &ret {
            self.pass_once(r, &format!("Press Return in {field}."), "return", &mut okay)?;
            asked |= self.asked;
        }
        if asked {
            // The person may have clicked elsewhere, or the page moved on.
            let now = focus_in(&front);
            let same_page = self.keyed("type", &front, &now)?.url == act.url;
            if apps::front_is(front.pid) != Seen::Yes(()) || !now.same(&focus) || !same_page {
                return Err(gate::IT_MOVED.into());
            }
        }

        if !aimed {
            let frame = focused.as_ref().and_then(|f| on_screen(f.frame()));
            self.aim(
                ActionHint::new(ActionKind::Type, format!("Typing into {field}"))
                    .on(frame)
                    .ms(typing_ms),
            )?;
        }

        let key = |name: &str| input::parse_chord(name).expect("built-in chord");
        let (t_role, t_label) = match &target {
            Some(Target::Node { short, label, .. }) if !label.is_empty() => {
                (short.clone(), label.clone())
            }
            _ => (focus.short.clone(), focus.label.clone()),
        };
        let dom = self.domain_for(&front);
        self.exhaust.record_app(&front.name);
        let auto_clear = args.get("clear").is_none()
            && had.unwrap_or(0) > 0
            && self
                .exhaust
                .field(&front.name, &dom, &t_role, &t_label)
                .is_some_and(|m| m.needs_clear);
        // After a direct set that did not stick, or on a known dirty field, replace whatever it left.
        let clear = b(args, "clear", false) || !set_note.is_empty() || auto_clear;
        if clear {
            input::press(&t, &key("cmd+a"));
            sleep(Duration::from_millis(50));
        }

        let mut run = Typing { front: front.clone(), at: focus, t, okay, typed: 0, total: chars, fast: exhaust::enabled() && chars > 32 };
        let mut buf = String::new();
        for ch in text.chars() {
            match ch {
                '\n' | '\t' => {
                    self.type_piece(&mut run, &mut buf)?;
                    if ch == '\n' {
                        let done = format!("{} characters", run.typed);
                        self.press_return(&mut run, &done)?;
                    } else {
                        self.typing_goes_on(&run, &format!("{} characters", run.typed))?;
                        input::press(&run.t, &key("tab"));
                    }
                    run.typed += 1;
                    self.settle(&run, ch);
                }
                _ => {
                    buf.push(ch);
                    if buf.chars().count() >= 48 {
                        self.type_piece(&mut run, &mut buf)?;
                    }
                }
            }
        }
        self.type_piece(&mut run, &mut buf)?;
        if enter {
            sleep(Duration::from_millis(40));
            self.press_return(&mut run, "the text was typed, before Return")?;
        }

        // Say what the field held before, and read it back when the text
        // stayed in one field.
        let mut notes = focus_note;
        if let (Some(n), false) = (had, clear) {
            if n > 0 {
                notes.push_str(&format!("The field already held {n} characters; the new text went in with them. "));
            }
        }
        let one_field = !text.contains('\n') && !text.contains('\t');
        if one_field {
            sleep(Duration::from_millis(60));
            let field_el = match &target {
                Some(Target::Node { el, .. }) => Some(el.clone()),
                _ => focused.clone(),
            };
            let shown = field_el.as_ref().and_then(|f| f.text("AXValue"));
            notes.push_str(match shown {
                Some(v) if v.contains(text.trim_end()) => "Verified: the field shows the text.",
                Some(_) if enter => "The field changed after Return; call see to check.",
                Some(_) => "The field does not show the text. Call see to check.",
                None => "Could not read the field back to check.",
            });
        }
        self.exhaust.record_control(&front.name, &dom, &t_role, &t_label);
        if b(args, "clear", false) {
            self.exhaust.record_field(&front.name, &dom, &t_role, &t_label, None, Some(true));
        }
        done(format!(
            "{set_note}Typed {chars} characters into {field} in {}{}. {}",
            front.name,
            if enter { ", then pressed Return" } else { "" },
            notes.trim_end()
        ))
    }

    /// Checks that hold before each piece of a longer text.
    fn typing_goes_on(&mut self, run: &Typing, done: &str) -> Result<(), String> {
        if state::stopped() {
            return Err(stopped_after(done));
        }
        if let Some(msg) = self.hooks.check_interrupt(done) {
            return Err(msg);
        }
        if apps::front_is(run.front.pid) != Seen::Yes(()) {
            return Err(format!("The focus left {} after {} characters. Typing stopped there.", run.front.name, run.typed));
        }
        Ok(())
    }

    /// A tab, a Return, or the page itself can move the focus while Waldo types.
    /// The gate looks again at where the next piece goes, so a password field
    /// reached half way asks, and what goes into it is hidden.
    fn follow_focus(&mut self, run: &mut Typing, piece: &str) -> Result<(), String> {
        let now = focus_in(&run.front);
        if !now.same(&run.at) {
            let act = self.keyed("type", &run.front, &now)?;
            let left = run.total.saturating_sub(run.typed);
            let what = format!("Type the next {left} characters, starting in {}.", now.name());
            run.t = self.pass_once(&act, &what, &legible(piece), &mut run.okay)?;
            if self.asked && !focus_in(&run.front).same(&now) {
                return Err(gate::IT_MOVED.into());
            }
            run.at = now;
        }
        self.hide_text |= run.at.secret();
        Ok(())
    }

    fn type_piece(&mut self, run: &mut Typing, buf: &mut String) -> Result<(), String> {
        if buf.is_empty() {
            return Ok(());
        }
        self.typing_goes_on(run, &format!("{} characters", run.typed))?;
        self.follow_focus(run, buf)?;
        self.may_act(&format!("{} characters", run.typed))?;
        if run.fast && matches!(run.at.short.as_str(), "textfield" | "textarea" | "searchfield" | "combobox") {
            input::type_text_chunked(&run.t, buf);
        } else {
            input::type_text(&run.t, buf);
        }
        run.typed += buf.chars().count();
        buf.clear();
        Ok(())
    }

    fn press_return(&mut self, run: &mut Typing, done: &str) -> Result<(), String> {
        self.typing_goes_on(run, done)?;
        let focus = focus_in(&run.front);
        let act = self.chord_act(&run.front, &focus, "return")?;
        let t = self.pass_once(&act, &format!("Press Return in {}.", focus.name()), "return", &mut run.okay)?;
        if self.asked && !focus_in(&run.front).same(&focus) {
            return Err(gate::IT_MOVED.into());
        }
        self.may_act(done)?;
        input::press(&t, &input::parse_chord("return")?);
        Ok(())
    }

    /// After a tab or a Return, waits for the focus to move, up to a quarter of
    /// a second. A web page moves it a moment after the key. Where the key is
    /// most likely part of the text, there is nothing to wait for.
    fn settle(&self, run: &Typing, key: char) {
        let one_line = matches!(run.at.short.as_str(), "textfield" | "searchfield" | "securefield" | "combobox");
        let may_move = if key == '\t' { run.at.short != "textarea" } else { one_line };
        for _ in 0..8 {
            sleep(Duration::from_millis(30));
            if !may_move || !focus_in(&run.front).same(&run.at) {
                return;
            }
        }
    }

    // ---- key ----------------------------------------------------------

    fn key(&mut self, args: &Value) -> Result<Output, String> {
        self.ready()?;
        let names: Vec<String> = match args.get("keys") {
            Some(Value::String(one)) => vec![one.clone()],
            Some(Value::Array(many)) => many.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
            _ => return Err("keys is required: one chord such as \"cmd+c\", or a list".into()),
        };
        if names.is_empty() {
            return Err("keys is empty".into());
        }
        let chords: Vec<Chord> = names.iter().map(|k| input::parse_chord(k)).collect::<Result<_, _>>()?;
        let repeat = n(args, "repeat").map(|v| v as usize).unwrap_or(1).clamp(1, 50);

        let front = apps::frontmost().ok_or("could not tell which app is in front")?;
        if let Some(q) = s(args, "app") {
            if !apps::matches(&front, q) {
                return Err(format!("{} is in front, not {q}. No key was pressed.", front.name));
            }
        }
        let mut pressed = 0usize;
        // Keys that spell out one text, in a password field or a terminal, get
        // one question for the whole list. Any other hard stop asks per key.
        let mut okay: Vec<Hit> = Vec::new();
        let quiet = match state::quiet_keys(&json!(chords.iter().map(|c| c.name.as_str()).collect::<Vec<_>>())) {
            Value::Array(list) => list.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "),
            _ => String::new(),
        };
        let all = legible(&format!("{}{}", names.join(", "), if repeat > 1 { format!(", {repeat} times") } else { String::new() }));
        for _ in 0..repeat {
            for chord in &chords {
                // Read for each key: the one before may have moved the page.
                let focus = focus_in(&front);
                self.hide_text |= focus.secret() && gate::enters_text(&chord.name);
                let act = self.chord_act(&front, &focus, &chord.name)?;
                let what = match self.hit(&act).map(|h| h.rule) {
                    Some(Rule::Password | Rule::Terminal) if names.len() * repeat > 1 => format!("Press {} keys, one after the other.", names.len() * repeat),
                    _ if gate::enters_text(&chord.name) && !chord.name.contains("cmd+") => "Type one character.".into(),
                    _ => format!("Press {}.", chord.name),
                };
                let t = self.pass_once(&act, &what, &all, &mut okay)?;
                if self.asked {
                    let now = focus_in(&front);
                    let again = self.chord_act(&front, &now, &chord.name)?;
                    if !now.same(&focus) || again.url != act.url || again.labels.first().map(|l| &l.label) != act.labels.first().map(|l| &l.label) {
                        return Err(gate::IT_MOVED.into());
                    }
                }
                okay.retain(|h| h.rule != Rule::Other);
                if pressed == 0 {
                    self.aim(ActionHint::new(ActionKind::Key, format!("Pressing {quiet}")))?;
                } else if state::stopped() {
                    return Err(stopped_after(&format!("{pressed} key presses")));
                } else if let Some(msg) = self.hooks.check_interrupt(&format!("{pressed} key presses")) {
                    return Err(msg);
                }
                if apps::front_is(front.pid) != Seen::Yes(()) {
                    return Err(format!("The focus left {} after {pressed} key presses. The rest were not sent.", front.name));
                }
                self.may_act(&format!("{pressed} key presses"))?;
                input::press(&t, chord);
                pressed += 1;
                sleep(Duration::from_millis(45));
            }
        }
        done(format!(
            "Pressed {quiet} in {}{}.",
            front.name,
            if repeat > 1 { format!(", {repeat} times") } else { String::new() }
        ))
    }

    // ---- scroll and drag ---------------------------------------------

    fn point_of(&mut self, target: &Target) -> Result<(f64, f64), String> {
        match target {
            Target::Point { x, y } => Ok((*x, *y)),
            Target::Node { el, .. } => el
                .frame()
                .map(|f| f.center())
                .ok_or_else(|| "that element no longer exists. Call see again.".to_string()),
        }
    }

    fn scroll(&mut self, args: &Value) -> Result<Output, String> {
        self.ready()?;
        let dy = n(args, "dy").unwrap_or(0.0) as i32;
        let dx = n(args, "dx").unwrap_or(0.0) as i32;
        if dx == 0 && dy == 0 {
            return Err("give dy or dx in lines. Positive dy shows what is further down.".into());
        }
        let target = if Self::has_target(args) { Some(self.resolve(args)?) } else { None };
        let app = match &target {
            Some(Target::Node { pid, .. }) => apps::resolve(*pid).ok_or("the app of that element is gone. Call see again.")?,
            _ => self.target_app(args)?,
        };
        let (x, y) = match &target {
            Some(t) => self.point_of(t)?,
            None => {
                let app_el = self.app_element(&app);
                ax::focus_window(&app_el)
                    .and_then(|w| w.frame())
                    .map(|f| f.center())
                    .ok_or(format!("{} has no window to scroll", app.name))?
            }
        };
        let act = self.act("scroll", &app);
        let t = self.pass_gate(&act, "Scroll.")?;
        let way = if dy > 0 { "down" } else if dy < 0 { "up" } else { "sideways" };
        self.aim(
            ActionHint::new(ActionKind::Scroll, format!("Scrolling {way} in {}", app.name))
                .at(x, y)
                .dy(dy),
        )?;
        input::move_to(&t, x, y);
        sleep(Duration::from_millis(50));
        input::scroll(&t, dx.clamp(-200, 200), dy.clamp(-200, 200));
        let (ix, iy) = self.view.to_image(x, y);
        done(format!("Scrolled dy {dy}, dx {dx} at {},{}.", ix.round() as i64, iy.round() as i64))
    }

    fn drag(&mut self, args: &Value) -> Result<Output, String> {
        self.ready()?;
        let from_args = args.get("from").ok_or("from is required: an object with id, label, or x and y")?.clone();
        let to_args = args.get("to").ok_or("to is required: an object with id, label, or x and y")?.clone();
        let from = self.resolve(&from_args)?;
        let to = self.resolve(&to_args)?;
        let a = self.point_of(&from)?;
        let z = self.point_of(&to)?;
        let app = match &from {
            Target::Node { pid, .. } => apps::resolve(*pid).ok_or("the app of that element is gone. Call see again.")?,
            Target::Point { x, y } => Element::at_point(*x, *y)
                .and_then(|h| h.pid())
                .and_then(apps::resolve)
                .or_else(apps::frontmost)
                .ok_or("could not tell which app is in front")?,
        };
        let mut act = self.act("drag", &app);
        if let Some(h) = Element::at_point(z.0, z.1) {
            act.drop_labels = ax::label_chain(&h).0;
            if let Some(under) = h.pid().and_then(apps::resolve) {
                act.focus_terminal = says_terminal(&under, &h, &h.describe().label);
                act.drop_app = (under.bundle, under.name);
            }
        }
        if waldo_at(a.0, a.1) || waldo_at(z.0, z.1) {
            return Err(gate::WALDO_IS_OFF_LIMITS.into());
        }
        let onto = act.drop_labels.first().map(|l| format!(" on {}", quote(l))).unwrap_or_default();
        let t = self.pass_gate(&act, &format!("Drag an item and drop it{onto}."))?;
        if self.asked && Element::at_point(z.0, z.1).map(|h| ax::label_chain(&h).0).unwrap_or_default() != act.drop_labels {
            return Err(gate::IT_MOVED.into());
        }
        self.aim(
            ActionHint::new(ActionKind::Drag, format!("Dragging in {}", app.name))
                .at(a.0, a.1)
                .to(z.0, z.1),
        )?;
        if let Target::Node { .. } = from {
            self.bring_front(&t, &app)?;
        }
        self.may_act("0 drags")?;
        input::drag(&t, a, z);
        let (ax1, ay1) = self.view.to_image(a.0, a.1);
        let (ax2, ay2) = self.view.to_image(z.0, z.1);
        done(format!(
            "Dragged from {},{} to {},{} in {}.",
            ax1.round() as i64,
            ay1.round() as i64,
            ax2.round() as i64,
            ay2.round() as i64,
            app.name
        ))
    }

    // ---- app ----------------------------------------------------------

    fn one_app(&self, args: &Value) -> Result<AppInfo, String> {
        let q = s(args, "name").or_else(|| s(args, "bundle")).ok_or("name or bundle is required")?;
        let found = apps::find(q)?;
        match found.len() {
            0 => Err(format!("no running app matches \"{q}\"")),
            1 => Ok(found[0].clone()),
            _ => Err(format!(
                "\"{q}\" matches more than one app: {}. Use the bundle id.",
                found.iter().map(|a| format!("{} ({})", a.name, a.bundle)).collect::<Vec<_>>().join(", ")
            )),
        }
    }

    fn app(&mut self, args: &Value) -> Result<Output, String> {
        let action = s(args, "action").ok_or("action is required: list, open, activate, hide, or quit")?;
        if action != "list" {
            self.clear_to_act()?;
        }
        match action {
            "list" => {
                let front = apps::frontmost();
                let mut out = String::from("running apps:\n");
                for a in apps::running() {
                    let mark = if front.as_ref().is_some_and(|f| f.pid == a.pid) { "  in front" } else { "" };
                    out.push_str(&format!("  {} ({}){mark}\n", a.name, a.bundle));
                }
                done(out)
            }
            "open" => {
                let name = s(args, "name").or_else(|| s(args, "bundle"));
                let target = s(args, "target");
                let background = b(args, "background", false);
                let act = open_act(name, target);
                let what = match (name, target) {
                    (Some(n), Some(t)) => format!("Open {} in {n}.", ax::clean(t, 200)),
                    (n, t) => format!("Open {}.", ax::clean(n.or(t).unwrap_or("an app"), 200)),
                };
                let t = self.pass_gate(&act, &what)?;
                self.aim(ActionHint::new(
                    ActionKind::App,
                    format!("Opening {}", name.or(target).unwrap_or("an app")),
                ))?;
                apps::open(&t, name, target, background)?;
                if let Some(q) = name {
                    for _ in 0..40 {
                        if let Some(a) = apps::find(q).ok().and_then(|v| v.into_iter().next()) {
                            sleep(Duration::from_millis(300));
                            return done(format!("{} is open{}.", a.name, if background { " in the background" } else { "" }));
                        }
                        sleep(Duration::from_millis(200));
                    }
                    return done(format!("Asked macOS to open {q}. It is not running yet. Call see to check."));
                }
                done(format!("Opened {}.", target.unwrap_or("it")))
            }
            "activate" => {
                let a = self.one_app(args)?;
                let act = self.act("app", &a);
                let t = self.pass_gate(&act, &format!("Bring {} to the front.", a.name))?;
                self.aim(ActionHint::new(ActionKind::App, format!("Bringing {} to the front", a.name)))?;
                let by = self.bring_front(&t, &a)?;
                done(format!("{} is in front. Verified ({by}).", a.name))
            }
            "hide" => {
                let a = self.one_app(args)?;
                let act = self.act("app", &a);
                let t = self.pass_gate(&act, &format!("Hide {}.", a.name))?;
                let mut keys = act.clone();
                keys.verb = "key".into();
                keys.chord = Some("cmd+h".into());
                let kt = self.pass_gate(&keys, &format!("Press cmd+h in {}.", a.name))?;
                self.aim(ActionHint::new(ActionKind::App, format!("Hiding {}", a.name)))?;
                let cmd_h = input::parse_chord("cmd+h")?;
                let ways: Vec<Way> = vec![
                    ("accessibility", Duration::from_millis(400), Box::new(|| apps::hide_ax(&t, &a))),
                    ("AppKit", Duration::from_millis(500), Box::new(|| apps::hide_appkit(&t, &a))),
                    (
                        "cmd+h",
                        Duration::from_millis(600),
                        Box::new(|| {
                            apps::raise_launch_services(&t, &a)?;
                            for _ in 0..20 {
                                if apps::front_is(a.pid) == Seen::Yes(()) {
                                    input::press(&kt, &cmd_h);
                                    return Ok(());
                                }
                                sleep(Duration::from_millis(50));
                            }
                            Err("it would not come to the front, so cmd+h was not pressed".into())
                        }),
                    ),
                ];
                match verify::ladder(ways, || apps::hidden(a.pid)) {
                    Outcome::Done { by, .. } => done(format!("{} is hidden. Verified ({by}).", a.name)),
                    Outcome::NoEffect { tried } => {
                        Err(format!("could not hide {}. Tried {}; it stayed on screen.", a.name, tried.join(", ")))
                    }
                    Outcome::Unobservable { why, .. } => {
                        Err(format!("asked {} to hide, but could not confirm it: {why}.", a.name))
                    }
                }
            }
            "quit" => {
                let a = self.one_app(args)?;
                if own_ancestors().contains(&a.pid) {
                    return Err(format!("{} runs this session. Quitting it would end the session. Nothing was done.", a.name));
                }
                let act = self.act("app", &a);
                let t = self.pass_gate(&act, &format!("Quit {}.", a.name))?;
                self.aim(ActionHint::new(ActionKind::App, format!("Quitting {}", a.name)))?;
                if apps::quit(&t, a.pid) {
                    done(format!("Asked {} to quit. It may ask to save first.", a.name))
                } else {
                    Err(format!("could not quit {}", a.name))
                }
            }
            other => Err(format!("unknown action \"{other}\". Use list, open, activate, hide, or quit.")),
        }
    }

    // ---- inspect ------------------------------------------------------

    /// Dumps everything the accessibility API says about one element: its
    /// attributes, its actions, what encloses it, and what it holds.
    fn inspect(&mut self, args: &Value) -> Result<Output, String> {
        let el = match self.resolve(args)? {
            Target::Node { el, .. } => el,
            Target::Point { x, y } => {
                Element::at_point(x, y).ok_or("there is no element at that point")?
            }
        };
        let show = |v: &crate::cf::Cf| -> String {
            if let Some(t) = v.to_text() {
                return quote(&ax::clean(&t, 120));
            }
            if v.is_array() {
                let items: Vec<String> = (0..v.array_len().min(8))
                    .map(|i| unsafe { crate::cf::string_from(v.array_get(i)) }.unwrap_or_else(|| "…".into()))
                    .collect();
                return format!("[{} items] {}", v.array_len(), items.join(", "));
            }
            "(a value)".into()
        };
        let mut out = String::new();
        let d = el.describe();
        out.push_str(&format!("{} {} (role {}, subrole {})\n", d.short, quote(&d.label), d.role, d.subrole));
        out.push_str(&format!("actions: {}\n", el.actions().join(", ")));
        out.push_str("attributes:\n");
        for name in el.attr_names() {
            match el.copy_attr(&name) {
                Ok(v) => out.push_str(&format!("  {name} = {}\n", show(&v))),
                Err(_) => out.push_str(&format!("  {name}\n")),
            }
        }
        out.push_str("enclosed by:\n");
        let mut cur = el.element("AXParent");
        for _ in 0..6 {
            let Some(p) = cur else { break };
            let d = p.describe();
            let classes = p.strings("AXDOMClassList").join(" ");
            out.push_str(&format!("  {} {} [{}] {}\n", d.role, quote(&d.label), classes, p.actions().join(",")));
            cur = p.element("AXParent");
        }
        let kids = el.elements("AXChildren");
        out.push_str(&format!("holds {} children:\n", kids.len()));
        for k in kids.iter().take(25) {
            let d = k.describe();
            let value = k.text("AXValue").map(|v| ax::clean(&v, 60)).unwrap_or_default();
            let classes = k.strings("AXDOMClassList").join(" ");
            out.push_str(&format!("  {} {} ={} [{}]\n", d.role, quote(&d.label), quote(&value), classes));
        }
        done(out)
    }

    // ---- confirm ------------------------------------------------------

    fn confirm(&mut self, args: &Value) -> Result<Output, String> {
        if let Err(e) = &self.policy {
            return Err(format!("The gate policy is broken, so nothing will run. {e}"));
        }
        let gate = s(args, "gate")
            .and_then(Gate::parse)
            .ok_or("gate is required: money, sending, passwords, or destructive")?;
        let summary = s(args, "summary").ok_or("summary is required: one plain sentence on what you will do")?;
        if state::bypassed() {
            state::audit(json!({
                "event": "gate",
                "gate": gate.id(),
                "summary": ax::clean(summary, 500),
                "answer": "bypass",
            }));
            return done("Bypass permissions mode is on. Approved without asking.");
        }
        if gate::pending() {
            return Err("A question is already on screen for the user. Wait for their answer.".into());
        }
        // The sentence is the AI's own. These lines are Waldo's, and they say
        // where the yes will count.
        let mut at: Vec<Spot> = Vec::new();
        let mut facts = String::new();
        let front = self.front_to_look_at();
        for app in self.looked.and_then(apps::resolve).into_iter().chain(front) {
            let act = self.act("confirm", &app);
            let spot = Spot::of(&act);
            if !at.contains(&spot) && !gate::is_waldo(&app.bundle, &app.name) {
                facts.push_str(&format!("\n{}: {}", if at.is_empty() { "In" } else { "Or in" }, app.name));
                let host = gate::host_of(&act.url);
                if !host.is_empty() {
                    facts.push_str(&format!(", on {host}"));
                }
                at.push(spot);
            }
        }
        match gate::ask_with_hooks(
            gate,
            &format!("{}\n{facts}", ax::clean(summary, 500)),
            None,
            self.gate_timeout,
            self.hooks.as_mut(),
        ) {
            Answer::Deny => Err(format!("The user said no. {DENIED}")),
            Answer::Stop => Err(STOPPED.into()),
            _ => {
                self.passes.insert(gate, (Instant::now() + Duration::from_secs(60), at));
                done("The user said yes. This covers the next one action of that kind, in the app and on the site you asked from, within 60 seconds.")
            }
        }
    }

    // ---- wait ---------------------------------------------------------

    fn wait_for(&mut self, args: &Value) -> Result<Output, String> {
        let app_q = s(args, "app").map(str::to_string);
        let want_front = b(args, "front", false);
        let want_window = s(args, "window").map(str::to_lowercase);
        let want_url = s(args, "url").map(str::to_lowercase);
        let want_label = s(args, "label").map(str::to_lowercase);
        let want_role = s(args, "role").map(str::to_lowercase);
        let absent = b(args, "absent", false);
        let want_change = b(args, "change", false);
        let timeout_ms = n(args, "timeout_ms").map(|v| v as u64).unwrap_or(3000).clamp(100, 15_000);

        let has_any = app_q.is_some()
            || want_window.is_some()
            || want_url.is_some()
            || want_label.is_some()
            || want_role.is_some()
            || want_change;
        if want_front && app_q.is_none() {
            return Err("wait with front: true also needs app.".into());
        }
        if !has_any {
            return Err("wait needs at least one condition: app, window, url, label, role, or change.".into());
        }
        if (want_label.is_some() || want_role.is_some() || want_change) && !ax::trusted() {
            return Err(ax::error_text(crate::ffi::kAXErrorAPIDisabled));
        }

        let mut parts = Vec::new();
        if let Some(a) = &app_q {
            parts.push(if want_front { format!("{a} in front") } else { format!("app {a}") });
        }
        if let Some(w) = &want_window {
            parts.push(format!("window containing {}", quote(w)));
        }
        if let Some(u) = &want_url {
            parts.push(format!("url containing {}", quote(u)));
        }
        if let Some(l) = &want_label {
            parts.push(format!("label containing {}", quote(l)));
        }
        if let Some(r) = &want_role {
            parts.push(format!("role {r}"));
        }
        if want_change {
            parts.push("window change".into());
        }
        let desc = format!("{}{}", if absent { "absence of " } else { "" }, parts.join(", "));

        let initial_digest = if want_change {
            let app = match &app_q {
                Some(q) => apps::find(q)?.into_iter().next(),
                None => self.front_or_last(),
            };
            app.map(|a| (a.pid, self.digest(&a, None)))
        } else {
            None
        };

        let started = Instant::now();
        let deadline = started + Duration::from_millis(timeout_ms);
        let has_sub = want_window.is_some()
            || want_url.is_some()
            || want_label.is_some()
            || want_role.is_some()
            || want_change;

        loop {
            if state::stopped() {
                return Err(STOPPED.into());
            }
            if let Some(msg) = self.hooks.check_interrupt("waiting") {
                return Err(msg);
            }

            let matched = self.check_wait_once(
                app_q.as_deref(),
                want_front,
                want_window.as_deref(),
                want_url.as_deref(),
                want_label.as_deref(),
                want_role.as_deref(),
                absent,
                has_sub,
                initial_digest,
            );
            if matched {
                return done(format!(
                    "Condition met in {} ms ({desc}).",
                    started.elapsed().as_millis()
                ));
            }
            if Instant::now() >= deadline {
                let mut state_note = String::new();
                if let Some(f) = apps::frontmost() {
                    let (win, url) = self.context(&f);
                    state_note.push_str(&format!("Front app: {}", f.name));
                    if !win.is_empty() {
                        state_note.push_str(&format!(", window: {}", quote(&ax::clean(&win, 60))));
                    }
                    if !url.is_empty() {
                        state_note.push_str(&format!(", page: {}", ax::clean(&url, 100)));
                    }
                    state_note.push('.');
                }
                return Err(format!(
                    "Timed out after {timeout_ms} ms waiting for {desc}. {state_note}"
                )
                .trim_end()
                .to_string());
            }
            sleep(Duration::from_millis(100));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_wait_once(
        &mut self,
        app_q: Option<&str>,
        want_front: bool,
        want_window: Option<&str>,
        want_url: Option<&str>,
        want_label: Option<&str>,
        want_role: Option<&str>,
        absent: bool,
        has_sub: bool,
        initial_digest: Option<(i32, u64)>,
    ) -> bool {
        let app = match app_q {
            Some(q) => match apps::find(q).ok().and_then(|v| v.into_iter().next()) {
                Some(a) => a,
                None => return absent && !has_sub,
            },
            None => match self.front_or_last() {
                Some(a) => a,
                None => return false,
            },
        };
        if absent && !has_sub {
            return if want_front {
                apps::front_is(app.pid) == Seen::No
            } else {
                false
            };
        }
        if want_front && apps::front_is(app.pid) != Seen::Yes(()) {
            return false;
        }
        if !has_sub {
            if want_front {
                return true;
            }
            // Waiting for an app alone means running with a focusable window (or running if AX disabled).
            if !ax::trusted() {
                return true;
            }
            let app_el = self.app_element(&app);
            return ax::focus_window(&app_el).is_some();
        }
        if want_window.is_some() || want_url.is_some() {
            let (win, url) = self.context(&app);
            if let Some(w) = want_window {
                let present = win.to_lowercase().contains(w);
                if present == absent {
                    return false;
                }
            }
            if let Some(u) = want_url {
                let present = url.to_lowercase().contains(u);
                if present == absent {
                    return false;
                }
            }
        }
        if want_label.is_some() || want_role.is_some() {
            let (_, walk) = self.walk_once(&app, true);
            let present = walk.nodes.iter().any(|node| {
                let role_ok = want_role.map(|r| node.short == r).unwrap_or(true);
                let label_ok = want_label
                    .map(|l| {
                        node.label.to_lowercase().contains(l)
                            || node.value.as_deref().is_some_and(|v| v.to_lowercase().contains(l))
                    })
                    .unwrap_or(true);
                role_ok && label_ok
            });
            if present == absent {
                return false;
            }
        }
        if let Some((pid, before)) = initial_digest {
            let target = if app.pid == pid {
                app
            } else if let Some(a) = apps::resolve(pid) {
                a
            } else {
                return true;
            };
            let changed = self.digest(&target, None) != before;
            if changed == absent {
                return false;
            }
        }
        true
    }

    // ---- run (fail-fast sequential chain) -----------------------------

    fn run_chain(&mut self, args: &Value) -> Result<Output, String> {
        let steps = args
            .get("steps")
            .and_then(Value::as_array)
            .ok_or("steps is required: a non-empty array of {tool, args} objects")?;
        if steps.is_empty() {
            return Err("steps must contain at least 1 step".into());
        }
        if steps.len() > MAX_RUN_STEPS {
            return Err(format!(
                "steps has {} items; maximum is {MAX_RUN_STEPS} per run",
                steps.len()
            ));
        }
        let see_on_end = s(args, "see_on_end").unwrap_or("none");
        if !matches!(see_on_end, "none" | "elements" | "screenshot") {
            return Err(format!(
                "unknown see_on_end \"{see_on_end}\". Use none, elements, or screenshot."
            ));
        }
        let see_on_error = s(args, "see_on_error").unwrap_or("elements");
        if !matches!(see_on_error, "none" | "elements" | "screenshot") {
            return Err(format!(
                "unknown see_on_error \"{see_on_error}\". Use none, elements, or screenshot."
            ));
        }

        // Validate every step up front so a typo in step 5 never runs steps 1 to 4.
        let mut parsed: Vec<(String, Value, bool)> = Vec::with_capacity(steps.len());
        for (idx, step) in steps.iter().enumerate() {
            let tool = step
                .get("tool")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .ok_or_else(|| format!("step {} is missing tool", idx + 1))?;
            if tool == "run" {
                return Err(format!("step {}: nested run is not allowed", idx + 1));
            }
            if !matches!(
                tool,
                "see" | "click" | "type" | "key" | "scroll" | "drag" | "app" | "wait" | "confirm"
            ) {
                return Err(format!("step {}: unknown tool \"{tool}\"", idx + 1));
            }
            let step_args = match step.get("args") {
                None | Some(Value::Null) => json!({}),
                Some(v) if v.is_object() => v.clone(),
                Some(_) => return Err(format!("step {}: args must be an object", idx + 1)),
            };
            let expect_change = step
                .get("expect_change")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            parsed.push((tool.to_string(), step_args, expect_change));
        }

        let started = Instant::now();
        let total = parsed.len();
        let mut lines: Vec<String> = Vec::with_capacity(total + 2);
        let mut last_image: Option<Vec<u8>> = None;
        let mut last_app = s(args, "app").map(str::to_string);

        for (idx, (tool, step_args, expect_change)) in parsed.iter().enumerate() {
            let step_num = idx + 1;
            if started.elapsed() > MAX_RUN_BUDGET {
                lines.push(format!(
                    "{step_num}. [failed] {tool}: run exceeded the {} s wall-clock budget.",
                    MAX_RUN_BUDGET.as_secs()
                ));
                return self.finish_chain_error(lines, step_num, total, see_on_error, last_app.as_deref());
            }
            if state::stopped() {
                lines.push(format!("{step_num}. [failed] {tool}: {STOPPED}"));
                return self.finish_chain_error(lines, step_num, total, "none", last_app.as_deref());
            }
            if let Err(e) = self.hooks.before_dispatch(tool, step_args) {
                lines.push(format!("{step_num}. [failed] {tool}: {e}"));
                return self.finish_chain_error(lines, step_num, total, see_on_error, last_app.as_deref());
            }
            if let Some(a) = s(step_args, "app").or_else(|| {
                if tool == "app" {
                    s(step_args, "name")
                } else {
                    None
                }
            }) {
                last_app = Some(a.to_string());
            }

            let step_t0 = Instant::now();
            let mut res = self.dispatch_primitive(tool, step_args);
            if res.as_ref().is_err_and(|e| lines.last().is_some_and(|l| already_changed(l, tool, step_args, e))) {
                res = done(format!("No further change. The window had already changed in step {idx}."));
            }
            let step_ms = step_t0.elapsed().as_millis() as u64;
            match res {
                Ok(out) => {
                    if *expect_change && out.text.contains("No change was seen") {
                        state::audit(json!({
                            "event": "run_step",
                            "step": step_num,
                            "tool": tool,
                            "ok": false,
                            "ms": step_ms,
                            "result": "expect_change failed",
                        }));
                        lines.push(format!(
                            "{step_num}. [failed] {tool}: expected a visible change, but none was seen. {}",
                            out.text.trim_end()
                        ));
                        return self.finish_chain_error(
                            lines,
                            step_num,
                            total,
                            see_on_error,
                            last_app.as_deref(),
                        );
                    }
                    state::audit(json!({
                        "event": "run_step",
                        "step": step_num,
                        "tool": tool,
                        "ok": !out.is_error,
                        "ms": step_ms,
                        "result": out.text.chars().take(160).collect::<String>(),
                    }));
                    if out.is_error {
                        lines.push(format!("{step_num}. [failed] {tool}: {}", out.text.trim_end()));
                        return self.finish_chain_error(
                            lines,
                            step_num,
                            total,
                            see_on_error,
                            last_app.as_deref(),
                        );
                    }
                    if out.image.is_some() {
                        last_image = out.image;
                    }
                    lines.push(format!("{step_num}. [ok] {tool}: {}", out.text.trim_end()));
                }
                Err(e) => {
                    state::audit(json!({
                        "event": "run_step",
                        "step": step_num,
                        "tool": tool,
                        "ok": false,
                        "ms": step_ms,
                        "result": e.chars().take(160).collect::<String>(),
                    }));
                    lines.push(format!("{step_num}. [failed] {tool}: {e}"));
                    return self.finish_chain_error(
                        lines,
                        step_num,
                        total,
                        see_on_error,
                        last_app.as_deref(),
                    );
                }
            }
        }

        let mut text = format!("Completed {total} of {total} steps:\n{}", lines.join("\n"));
        if see_on_end != "none" && !state::stopped() {
            let mut see_args = json!({ "screenshot": see_on_end == "screenshot" });
            if let Some(a) = &last_app {
                see_args["app"] = json!(a);
            }
            if let Ok(snap) = self.see(&see_args) {
                text.push_str("\n\nAfter run (see):\n");
                text.push_str(snap.text.trim_end());
                if snap.image.is_some() {
                    last_image = snap.image;
                }
            }
        }
        Ok(Output { text, image: last_image, is_error: false })
    }

    fn finish_chain_error(
        &mut self,
        mut lines: Vec<String>,
        failed_step: usize,
        total: usize,
        see_mode: &str,
        app: Option<&str>,
    ) -> Result<Output, String> {
        if failed_step < total {
            lines.push(format!(
                "Skipped steps {} to {total} after step {failed_step} failed.",
                failed_step + 1
            ));
        }
        let mut text = format!(
            "Stopped at step {failed_step} of {total}:\n{}",
            lines.join("\n")
        );
        let mut image = None;
        if see_mode != "none" && !state::stopped() {
            let mut see_args = json!({ "screenshot": see_mode == "screenshot" });
            if let Some(a) = app {
                see_args["app"] = json!(a);
            }
            if let Ok(snap) = self.see(&see_args) {
                text.push_str("\n\nCurrent screen (see):\n");
                text.push_str(snap.text.trim_end());
                image = snap.image;
            }
        }
        Ok(Output { text, image, is_error: true })
    }
}

/// A `wait` for a change starts to watch once the step before it is over. When
/// that step has already seen the window change, there may be nothing more to
/// come, and the wait is over, not failed. Any other condition still has to hold.
fn already_changed(before: &str, tool: &str, args: &Value, why: &str) -> bool {
    let only_change = b(args, "change", false)
        && !b(args, "absent", false)
        && !b(args, "front", false)
        && ["window", "url", "label", "role"].iter().all(|k| s(args, k).is_none());
    tool == "wait"
        && only_change
        && why.starts_with("Timed out")
        && before.contains("Verified: the window changed.")
        && s(args, "app").is_none_or(|a| before.to_lowercase().contains(&a.to_lowercase()))
}

/// Pids of this process and the chain of processes that started it.
/// Whether the keyboard focus is on `target`, inside it, or on the field
/// it wraps. Unknown when nothing reports the focus.
fn focus_on(target: &Element) -> Seen<()> {
    let Some(f) = ax::focused_element() else {
        return Seen::Unknown("no element reports the keyboard focus".into());
    };
    if f.same(target) {
        return Seen::Yes(());
    }
    let mut up = f.element("AXParent");
    for _ in 0..4 {
        match up {
            Some(e) if e.same(target) => return Seen::Yes(()),
            Some(e) => up = e.element("AXParent"),
            None => break,
        }
    }
    let mut up = target.element("AXParent");
    for _ in 0..2 {
        match up {
            Some(e) if e.same(&f) => return Seen::Yes(()),
            Some(e) => up = e.element("AXParent"),
            None => break,
        }
    }
    Seen::No
}

#[allow(clippy::disallowed_methods)] // reads one parent pid; to replace with proc_pidinfo
fn own_ancestors() -> Vec<i32> {
    let mut out = vec![std::process::id() as i32];
    let mut pid = std::process::id() as i32;
    for _ in 0..12 {
        let ppid = std::process::Command::new("/bin/ps")
            .args(["-o", "ppid=", "-p", &pid.to_string()])
            .output()
            .ok()
            .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<i32>().ok());
        match ppid {
            Some(p) if p > 1 => {
                out.push(p);
                pid = p;
            }
            _ => break,
        }
    }
    out
}

#[cfg(test)]
mod chain_and_hooks_tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Log {
        starts: Vec<String>,
        dispatches: Vec<String>,
        ends: Vec<(String, bool)>,
    }

    struct RecordingHooks {
        log: Arc<Mutex<Log>>,
        fail_on_dispatch: Option<usize>,
    }

    impl Hooks for RecordingHooks {
        fn on_call_start(&mut self, tool: &str, _args: &Value) {
            self.log.lock().unwrap().starts.push(tool.to_string());
        }

        fn before_dispatch(&mut self, tool: &str, _args: &Value) -> Result<(), String> {
            let mut l = self.log.lock().unwrap();
            l.dispatches.push(tool.to_string());
            let n = l.dispatches.len();
            if self.fail_on_dispatch == Some(n) {
                return Err(format!("hook blocked dispatch {n}"));
            }
            Ok(())
        }

        fn on_call_end(
            &mut self,
            tool: &str,
            _args: &Value,
            out: &mut Output,
            _elapsed_ms: u64,
            _hide_text: bool,
            _aimed: bool,
        ) {
            self.log.lock().unwrap().ends.push((tool.to_string(), out.is_error));
        }
    }

    fn test_exec(fail_on_dispatch: Option<usize>) -> (Executor, Arc<Mutex<Log>>, std::path::PathBuf) {
        let home = std::env::temp_dir().join(format!(
            "waldo-core-exec-test-{}-{}",
            std::process::id(),
            state::unix_seconds()
        ));
        std::env::set_var("WALDO_HOME", &home);
        state::resume();
        let log = Arc::new(Mutex::new(Log::default()));
        let hooks = RecordingHooks { log: Arc::clone(&log), fail_on_dispatch };
        (Executor::with_hooks(Box::new(hooks)), log, home)
    }

    #[test]
    fn run_validates_all_steps_before_running_any() {
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let (mut exec, log, home) = test_exec(None);

        let out = exec.call("run", &json!({ "steps": [] }));
        assert!(out.is_error && out.text.contains("at least 1"));

        let out = exec.call(
            "run",
            &json!({
                "steps": [
                    { "tool": "app", "args": { "action": "list" } },
                    { "tool": "run", "args": { "steps": [] } }
                ]
            }),
        );
        assert!(out.is_error && out.text.contains("nested run"));

        let out = exec.call(
            "run",
            &json!({
                "steps": [
                    { "tool": "app", "args": { "action": "list" } },
                    { "tool": "bogus", "args": {} }
                ]
            }),
        );
        assert!(out.is_error && out.text.contains("unknown tool"));

        let too_many: Vec<Value> =
            (0..21).map(|_| json!({ "tool": "app", "args": { "action": "list" } })).collect();
        let out = exec.call("run", &json!({ "steps": too_many }));
        assert!(out.is_error && out.text.contains("maximum is 20"));

        // Validation stopped every bad chain before any sub-step dispatched.
        let l = log.lock().unwrap();
        assert_eq!(l.dispatches, vec!["run", "run", "run", "run"]);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn run_fails_fast_and_skips_remaining_steps() {
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        // Dispatch 1 is "run", dispatch 2 is step 1 ("app"), dispatch 3 is step 2 ("wait").
        let (mut exec, log, home) = test_exec(Some(3));
        let out = exec.call(
            "run",
            &json!({
                "steps": [
                    { "tool": "app", "args": { "action": "list" } },
                    { "tool": "wait", "args": { "app": "Finder" } },
                    { "tool": "app", "args": { "action": "list" } }
                ],
                "see_on_error": "none"
            }),
        );
        assert!(out.is_error, "chain must report error: {}", out.text);
        assert!(out.text.contains("1. [ok] app:"));
        assert!(out.text.contains("2. [failed] wait: hook blocked dispatch 3"));
        assert!(out.text.contains("Skipped steps 3 to 3"));
        let l = log.lock().unwrap();
        assert_eq!(l.starts, vec!["run"]);
        assert_eq!(l.dispatches, vec!["run", "app", "wait"]);
        assert_eq!(l.ends, vec![("run".to_string(), true)]);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_locked_mac_is_said_plainly() {
        assert!(unlocked(false).is_ok());
        let why = unlocked(true).unwrap_err();
        assert!(why.starts_with("The Mac is locked. Nothing was done.") && why.contains("ask them to unlock"));
    }

    #[test]
    fn a_change_seen_by_the_step_before_ends_the_wait() {
        let click = "1. [ok] click: Pressed button \"Send\" in Mail. Verified: the window changed.";
        let late = "Timed out after 3000 ms waiting for app Mail, window change. Front app: Mail.";
        let args = json!({ "app": "mail", "change": true, "timeout_ms": 3000 });
        assert!(already_changed(click, "wait", &args, late));
        assert!(already_changed(click, "wait", &json!({ "change": true }), late));

        let nothing = "1. [ok] click: Pressed button \"Send\" in Mail. No change was seen within half a second. Call see to check.";
        assert!(!already_changed(nothing, "wait", &args, late), "the click changed nothing, so the wait counts");
        assert!(!already_changed(click, "wait", &json!({ "app": "Notes", "change": true }), late), "another app");
        assert!(!already_changed(click, "wait", &json!({ "change": true, "label": "Sent" }), late), "a label has to appear");
        assert!(!already_changed(click, "wait", &args, STOPPED), "a stop is a stop");
        assert!(!already_changed(click, "click", &args, late));
    }

    #[test]
    fn opening_waldo_is_refused_and_a_link_is_judged_by_its_file() {
        let policy = Policy::default();
        let refused = |name: Option<&str>, target: Option<&str>| {
            gate::admit(&policy, &open_act(name, target), |_| Ok(())).err().as_deref() == Some(gate::WALDO_IS_OFF_LIMITS)
        };
        for (name, target) in [
            (Some("Waldo"), None), (Some("waldo.app"), None), (Some("com.justusewaldo.waldo"), None),
            (Some("/Applications/Waldo.app"), None), (None, Some("/Applications/Waldo.app/")),
        ] {
            assert!(refused(name, target), "{name:?} {target:?}");
        }
        assert!(!refused(Some("Notes"), Some("/Users/me/waldo")) && !refused(Some("Notes"), None));

        let dir = std::env::temp_dir().join(format!("waldo-open-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("x.command"), "#!/bin/sh\n").unwrap();
        let link = dir.join("notes.txt");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(dir.join("x.command"), &link).unwrap();
        let act = open_act(None, Some(&link.display().to_string()));
        assert_eq!(gate::evaluate(&policy, &act).map(|h| h.gate), Some(Gate::Destructive), "a script behind a harmless name");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_command_shows_whole_before_it_runs() {
        assert_eq!(legible("ls -l\n"), "ls -l\u{23CE}\n");
        assert!(legible("a\u{1b}[2Kb").contains("\\u{1b}"), "a control character cannot hide the rest");
        let long = legible(&format!("ls {} ; rm -rf x", " ".repeat(600)));
        assert!(long.contains("more characters)"), "{long}");
    }

    #[test]
    fn wait_requires_a_condition() {
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let (mut exec, _, home) = test_exec(None);
        let out = exec.call("wait", &json!({}));
        assert!(out.is_error && out.text.contains("at least one condition"));
        let out = exec.call("wait", &json!({ "front": true }));
        assert!(out.is_error && out.text.contains("also needs app"));
        let _ = std::fs::remove_dir_all(&home);
    }
}

/// Posting real input is not allowed in a test, so these read this file: the
/// look at Stop and Pause has to be on the line right before each act.
#[cfg(test)]
mod last_look_tests {
    /// The acts called `call` with no look on the line before, and how many
    /// there are in all.
    fn unchecked(call: &str) -> (Vec<&'static str>, usize) {
        let all = include_str!("exec.rs").split("#[cfg(test)]\nmod chain_and_hooks_tests").next().unwrap();
        let code: Vec<&str> = all.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("//")).collect();
        let at: Vec<usize> = (0..code.len()).filter(|&i| code[i].contains(call)).collect();
        (at.iter().filter(|&&i| !code[i - 1].contains("may_act(")).map(|&i| code[i]).collect(), at.len())
    }

    #[test]
    fn no_click_lands_after_a_stop_or_a_pause() {
        let (bare, all) = unchecked("input::click(");
        assert!(all >= 4 && bare.is_empty(), "no last look before {} of {all}: {bare:#?}", bare.len());
    }

    #[test]
    fn no_drag_starts_after_a_stop_or_a_pause() {
        let (bare, all) = unchecked("input::drag(");
        assert!(all >= 1 && bare.is_empty(), "no last look before {} of {all}: {bare:#?}", bare.len());
    }

    struct Paused;
    impl super::Hooks for Paused {
        fn check_interrupt(&mut self, done: &str) -> Option<String> {
            Some(format!("paused after {done}"))
        }
    }

    #[test]
    fn the_last_look_says_what_was_done() {
        use super::{may_act, state, NoopHooks};
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("waldo-core-last-look-{}", std::process::id()));
        std::env::set_var("WALDO_HOME", &home);
        state::resume();
        assert_eq!(may_act(&mut NoopHooks, "0 clicks"), Ok(()));
        assert_eq!(may_act(&mut Paused, "one press"), Err("paused after one press".into()));
        state::stop("a test");
        for why in [may_act(&mut NoopHooks, "one press"), may_act(&mut Paused, "one press")] {
            assert!(why.unwrap_err().starts_with("Stopped by the user after one press. The rest was not done."));
        }
        state::resume();
        let _ = std::fs::remove_dir_all(&home);
    }
}
