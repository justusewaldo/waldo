//! Native Linux tool executor for `waldo-runtime`.
//!
//! Uses AT-SPI2 + XDG Desktop Portal screenshots (`linux_desktop`) together
//! with `/dev/uinput` kernel virtual HID input (`linux_input`), while sharing
//! Waldo's exact `gate::Ticket` hard stops, `exhaust.json` learning,
//! `STOP`/`PAUSE`/`BYPASS` switches, and `audit.jsonl`.

use crate::android::{self, AndroidExecutor};
use crate::exhaust::{self, Exhaust};
use crate::gate::{self, Act, Answer, Gate, Labeled, Policy, Ticket};
use crate::geom::{Rect, View};
use crate::input::{self, Button, Chord, VirtualHid};
use crate::linux_desktop::{AppInfo, DesktopClient, Display, Node};
use crate::overlay::{self, Aim, Kind};
use crate::state;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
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

const PAUSED_ACT: &str = "The user paused you, then pressed play. The screen may have changed while you \
waited, so this was not done. Call see, then act again.";

const LEAN_MAX: usize = 40;

static SHOT_SEQ: AtomicU64 = AtomicU64::new(0);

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

fn quote(label: &str) -> String {
    format!("\"{}\"", label.replace('"', "'"))
}

fn in_view(f: &Rect) -> bool {
    f.w >= 3.0 && f.h >= 3.0
}

fn pick(ranks: &[u8], max: usize, upto: u8) -> Vec<usize> {
    let mut picked: Vec<usize> = Vec::new();
    for r in 0..upto {
        let room = max.saturating_sub(picked.len());
        picked.extend((0..ranks.len()).filter(|&k| ranks[k] == r).take(room));
    }
    picked.sort_unstable();
    picked
}

fn app_matches(app: &AppInfo, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return false;
    }
    app.name.to_lowercase() == q
        || app.raw.to_lowercase() == q
        || app.bundle.to_lowercase() == q
        || app.name.to_lowercase().contains(&q)
        || app.raw.to_lowercase().contains(&q)
        || app.bundle.to_lowercase().contains(&q)
}

fn describe_target(short: &str, label: &str) -> String {
    if label.is_empty() {
        format!("an unlabelled {short}")
    } else {
        format!("{short} {}", quote(label))
    }
}

/// What the overlay calls the thing an act is on: its label, else its kind.
fn shown(short: &str, label: &str) -> String {
    let clean: String = label.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(40).collect();
    if !clean.is_empty() {
        return clean;
    }
    match short {
        "textfield" | "textarea" | "searchfield" | "securefield" | "combobox" => "a text field".into(),
        "" => "a spot".into(),
        other => format!("a {other}"),
    }
}

enum Target {
    Node(Node),
    Point { x: f64, y: f64 },
}

pub struct Executor {
    policy: Result<Policy, String>,
    desktop: Option<DesktopClient>,
    hid: Option<VirtualHid>,
    android: AndroidExecutor,
    table: Vec<Node>,
    displays: Vec<Display>,
    view: View,
    passes: HashMap<Gate, Instant>,
    windows: HashMap<(Gate, String), Instant>,
    gate_timeout: Duration,
    max_edge: f64,
    hide_text: bool,
    aimed: bool,
    last_at: Option<(f64, f64)>,
    active_win: Option<Rect>,
    exhaust: Exhaust,
    domains: HashMap<i32, String>,
    urls: HashMap<i32, String>,
    titles: HashMap<i32, String>,
}

impl Default for Executor {
    fn default() -> Self {
        Self::new()
    }
}

impl Executor {
    pub fn new() -> Executor {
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
        let default_bounds = Rect { x: 0.0, y: 0.0, w: 1920.0, h: 1080.0 };
        Executor {
            policy: Policy::load(),
            desktop: None,
            hid: None,
            android: AndroidExecutor::new(),
            table: Vec::new(),
            displays: Vec::new(),
            view: View::for_display(1, default_bounds, 1.0, max_edge),
            passes: HashMap::new(),
            windows: HashMap::new(),
            gate_timeout: Duration::from_secs(gate_secs),
            max_edge,
            hide_text: false,
            aimed: false,
            last_at: None,
            active_win: None,
            exhaust: Exhaust::load(),
            domains: HashMap::new(),
            urls: HashMap::new(),
            titles: HashMap::new(),
        }
    }

    fn desktop(&mut self) -> Result<&mut DesktopClient, String> {
        if self.desktop.is_none() {
            self.desktop = Some(DesktopClient::start()?);
        }
        Ok(self.desktop.as_mut().expect("desktop started"))
    }

    fn hid(&mut self) -> Result<&mut VirtualHid, String> {
        if self.hid.is_none() {
            self.hid = Some(VirtualHid::open()?);
        }
        Ok(self.hid.as_mut().expect("hid opened"))
    }

    fn ensure_displays(&mut self) -> Result<Vec<Display>, String> {
        if self.displays.is_empty() {
            self.displays = self.desktop()?.displays()?;
        }
        Ok(self.displays.clone())
    }

    /// Converts global logical screen coordinates `(gx, gy)` to `[0.0, 1.0]`
    /// normalized across the combined desktop bounding box for `/dev/uinput`.
    fn normalize_screen(&mut self, gx: f64, gy: f64) -> Result<(f64, f64), String> {
        let displays = self.ensure_displays()?;
        let min_x = displays.iter().map(|d| d.bounds.x).fold(f64::INFINITY, f64::min);
        let min_y = displays.iter().map(|d| d.bounds.y).fold(f64::INFINITY, f64::min);
        let max_x = displays.iter().map(|d| d.bounds.x + d.bounds.w).fold(f64::NEG_INFINITY, f64::max);
        let max_y = displays.iter().map(|d| d.bounds.y + d.bounds.h).fold(f64::NEG_INFINITY, f64::max);
        let w = (max_x - min_x).max(1.0);
        let h = (max_y - min_y).max(1.0);
        Ok((((gx - min_x) / w).clamp(0.0, 1.0), ((gy - min_y) / h).clamp(0.0, 1.0)))
    }

    pub fn call(&mut self, tool: &str, args: &Value) -> Output {
        if android::env_enabled() {
            let out = self.android.call(tool, args);
            return Output { text: out.text, image: out.image, is_error: out.is_error };
        }
        let started = Instant::now();
        self.hide_text = false;
        self.aimed = false;
        overlay::touch(tool);
        let result = self.dispatch(tool, args);
        let mut out = match result {
            Ok(o) => o,
            Err(e) => Output { text: e, image: None, is_error: true },
        };
        // The person steered while this call ran or waited: the AI reads it now.
        // Under `waldo do` with an agent's CLI, Waldo hands it over as a real
        // user turn instead, so the queue is left for him.
        let steers = if state::steer_by_owner() { Vec::new() } else { state::take_steers() };
        if !steers.is_empty() {
            out.text.push_str(&state::steer_message(&steers));
        }
        // The full call and result, with its screenshot, for the run's trace.
        crate::trace::tool(
            tool,
            args,
            &out.text,
            out.is_error,
            out.image.as_deref(),
            started.elapsed().as_millis() as u64,
            self.hide_text,
            &steers,
        );
        if self.aimed {
            overlay::result(!out.is_error, out.text.contains("Verified"));
        }
        overlay::idle();
        let mut logged = args.clone();
        if let Some(text) = logged.get("text").and_then(Value::as_str).map(str::to_string) {
            let count = text.chars().count();
            let shown: String = if self.hide_text { String::new() } else { text.chars().take(80).collect() };
            logged["text"] = json!({ "chars": count, "start": shown });
        }
        state::audit(json!({
            "event": "tool",
            "target": "linux",
            "tool": tool,
            "args": logged,
            "ok": !out.is_error,
            "result": out.text.chars().take(240).collect::<String>(),
            "ms": started.elapsed().as_millis() as u64,
        }));
        out
    }

    fn dispatch(&mut self, tool: &str, args: &Value) -> Result<Output, String> {
        self.wait_if_paused(tool, args)?;
        if state::stopped() {
            return Err(STOPPED.into());
        }
        match tool {
            "see" => self.see(args),
            "click" => self.click(args),
            "type" => self.type_text(args),
            "key" => self.key(args),
            "scroll" => self.scroll(args),
            "drag" => self.drag(args),
            "app" => self.app(args),
            "confirm" => self.confirm(args),
            "inspect" => self.inspect(args),
            other => Err(format!("there is no tool named \"{other}\"")),
        }
    }

    fn is_act(tool: &str, args: &Value) -> bool {
        matches!(tool, "click" | "type" | "key" | "scroll" | "drag")
            || (tool == "app" && s(args, "action").is_some_and(|a| a != "list"))
    }

    fn wait_if_paused(&mut self, tool: &str, args: &Value) -> Result<(), String> {
        if !state::paused() {
            return Ok(());
        }
        overlay::waiting();
        let started = Instant::now();
        while state::paused() {
            if state::stopped() {
                return Err(STOPPED.into());
            }
            if started.elapsed() > state::PAUSE_LIMIT {
                return Err(state::PAUSED_TOO_LONG.into());
            }
            sleep(Duration::from_millis(200));
        }
        if Self::is_act(tool, args) {
            return Err(PAUSED_ACT.into());
        }
        Ok(())
    }

    fn ready(&mut self) -> Result<(), String> {
        if let Err(e) = &self.policy {
            return Err(format!("The gate policy is broken, so nothing will run. {e}"));
        }
        if gate::pending() {
            return Err("A question is on screen for the user. Wait for their answer.".into());
        }
        Ok(())
    }

    fn on_screen(&self, frame: Rect) -> Option<Rect> {
        if !in_view(&frame) {
            return None;
        }
        let (x, y) = frame.center();
        if self.displays.is_empty() || self.displays.iter().any(|d| d.bounds.contains(x, y)) {
            Some(frame)
        } else {
            None
        }
    }

    /// Places an act on screen: the element's frame when known, else the last
    /// spot acted on, else the active window's centre, so Waldo's hand moves
    /// onto the page rather than sitting in the corner.
    fn place(&self, aim: Aim, frame: Option<Rect>) -> Aim {
        if let Some(f) = frame.and_then(|r| self.on_screen(r)) {
            return aim.on(Some(f));
        }
        if let Some((x, y)) = self.last_at {
            return aim.at(x, y);
        }
        if let Some(w) = self.active_win.and_then(|r| self.on_screen(r)) {
            let (cx, cy) = w.center();
            return aim.at(cx, cy);
        }
        aim
    }

    fn aim(&mut self, aim: Aim) -> Result<(), String> {
        self.aimed = true;
        if let Some(pt) = aim.point() {
            self.last_at = Some(pt);
        }
        overlay::aim(&aim);
        if state::stopped() {
            return Err(STOPPED.into());
        }
        Ok(())
    }

    fn domain_for(&self, pid: i32) -> String {
        self.domains.get(&pid).cloned().unwrap_or_else(|| "*".into())
    }

    fn act_for(&self, verb: &str, app_name: &str, app_bundle: &str, pid: i32) -> Act {
        Act {
            verb: verb.into(),
            app_name: app_name.into(),
            app_bundle: app_bundle.into(),
            window: self.titles.get(&pid).cloned().unwrap_or_default(),
            url: self.urls.get(&pid).cloned().unwrap_or_default(),
            ..Default::default()
        }
    }

    fn would_stop(&self, act: &Act) -> bool {
        self.policy.as_ref().map(|p| gate::evaluate(p, act).is_some()).unwrap_or(true)
    }

    fn pass_gate(&mut self, act: &Act, what: &str) -> Result<Ticket, String> {
        let policy = self.policy.as_ref().map_err(|e| e.clone())?;
        let passes = &mut self.passes;
        let windows = &mut self.windows;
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
            if let Some(until) = passes.remove(&hit.gate) {
                if now < until {
                    state::audit(json!({ "event": "gate", "gate": hit.gate.id(), "answer": "confirmed earlier", "summary": what }));
                    return Ok(());
                }
            }
            if let Some(place) = &hit.place {
                if windows.get(&(hit.gate, place.clone())).is_some_and(|until| now < *until) {
                    return Ok(());
                }
            }
            let mut summary = format!("{what}\n\nApp: {}", act.app_name);
            if !act.window.is_empty() {
                summary.push_str(&format!("\nWindow: {}", act.window));
            }
            if !act.url.is_empty() {
                summary.push_str(&format!("\nPage: {}", act.url));
            }
            summary.push_str(&format!("\nWhy this stops: {}.", hit.why));
            match gate::ask(hit.gate, &summary, hit.place.as_deref(), timeout) {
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

    fn changed(&mut self, pid: Option<i32>, app: Option<&str>, hid: Option<u64>, before: u64) -> bool {
        for wait in [90u64, 160, 250] {
            sleep(Duration::from_millis(wait));
            let after = self.desktop().ok().map(|d| d.digest(pid, app, hid)).unwrap_or(before);
            if after != before {
                return true;
            }
        }
        false
    }

    // ---- see ----------------------------------------------------------

    fn see(&mut self, args: &Value) -> Result<Output, String> {
        let want_shot = b(args, "screenshot", true);
        let want_tree = b(args, "elements", true);
        let filter = s(args, "filter").map(str::to_lowercase);
        let lean = n(args, "max").is_none() && filter.is_none();
        let max = n(args, "max").map(|v| v as usize).unwrap_or(LEAN_MAX).clamp(1, 600);

        let displays = self.ensure_displays()?;
        let disp = match n(args, "display") {
            Some(v) => displays
                .get((v as usize).saturating_sub(1))
                .cloned()
                .ok_or_else(|| format!("there is no display {v}. There are {}.", displays.len()))?,
            None => displays[0].clone(),
        };
        self.view = View::for_display(disp.index, disp.bounds, disp.native, self.max_edge);
        let view = self.view;

        if let Some(z) = args.get("zoom").and_then(Value::as_array) {
            let v: Vec<f64> = z.iter().filter_map(Value::as_f64).collect();
            if v.len() != 4 || v[2] < 4.0 || v[3] < 4.0 {
                return Err("zoom takes [x, y, width, height] in image pixels".into());
            }
            let sx = disp.phys_w as f64 / view.img_w.max(1) as f64;
            let sy = disp.phys_h as f64 / view.img_h.max(1) as f64;
            let crop = [v[0] * sx, v[1] * sy, v[2] * sx, v[3] * sy];
            let long = crop[2].max(crop[3]).max(1.0);
            let k = (self.max_edge / long).min(1.0);
            let out_w = (crop[2] * k).round().max(1.0) as u32;
            let out_h = (crop[3] * k).round().max(1.0) as u32;
            let seq = SHOT_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = state::tmp_dir().join(format!("zoom-{}-{}.jpg", std::process::id(), seq));
            let lx = disp.bounds.w / view.img_w.max(1) as f64;
            let ly = disp.bounds.h / view.img_h.max(1) as f64;
            let zoom_rect = Rect {
                x: disp.bounds.x + v[0] * lx,
                y: disp.bounds.y + v[1] * ly,
                w: v[2] * lx,
                h: v[3] * ly,
            };
            let desktop = self.desktop()?;
            let (w, h) = overlay::veil_capture(Some(zoom_rect), || {
                desktop.screenshot(&path, out_w, out_h, Some(crop))
            })?;
            let jpeg = std::fs::read(&path).map_err(|e| format!("could not read zoom screenshot: {e}"))?;
            let _ = std::fs::remove_file(&path);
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

        // Capture the veiled screenshot BEFORE walking AT-SPI so desktop.py has
        // the fresh frame's edge map ready to localize native Wayland windows.
        let mut image = None;
        let mut shot_err = None;
        if want_shot {
            let seq = SHOT_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = state::tmp_dir().join(format!("shot-{}-{}.jpg", std::process::id(), seq));
            let shot = self.desktop().and_then(|desktop| {
                overlay::veil_capture(Some(disp.bounds), || {
                    desktop.screenshot(&path, view.img_w, view.img_h, None)
                })
            });
            match shot {
                Ok(_) => match std::fs::read(&path) {
                    Ok(bytes) => image = Some(bytes),
                    Err(e) => shot_err = Some(format!("{e}")),
                },
                Err(e) => shot_err = Some(e),
            }
            let _ = std::fs::remove_file(&path);
        }

        let (apps, front) = self.desktop()?.apps()?;
        let asked_app = s(args, "app").map(str::to_string);
        let target_query = asked_app
            .clone()
            .or_else(|| front.as_ref().map(|f| f.name.clone()))
            .or_else(|| self.exhaust.last_app().map(str::to_string));

        let mut out = String::new();
        out.push_str("platform: Linux (GNOME Wayland; use ctrl instead of cmd for shortcuts)\n");
        if let Some(f) = &front {
            out.push_str(&format!("front app: {} ({})\n", f.name, f.bundle));
            self.exhaust.record_app(&f.name);
        }

        let walk = if want_tree {
            match target_query.as_deref() {
                Some(q) => self.desktop()?.walk(Some(q), None).ok(),
                None => self.desktop()?.walk(None, None).ok(),
            }
        } else {
            None
        };

        if let Some(ref w) = walk {
            if in_view(&w.win_frame) {
                self.active_win = Some(w.win_frame);
            }
            if front.as_ref().is_none_or(|f| f.pid != w.app.pid) {
                out.push_str(&format!("reading: {} ({})\n", w.app.name, w.app.bundle));
            }
            if !w.win_title.is_empty() {
                out.push_str(&format!("window: {}\n", quote(&w.win_title)));
                self.titles.insert(w.app.pid, w.win_title.clone());
            }
            if let Some(u) = &w.url {
                out.push_str(&format!("page: {u}\n"));
                self.urls.insert(w.app.pid, u.clone());
                let dom = exhaust::extract_domain(Some(u));
                if dom != "*" {
                    self.domains.insert(w.app.pid, dom);
                }
            }
            self.exhaust.record_app(&w.app.name);
        }

        out.push_str(&format!(
            "display {} of {}: image {}x{}. Every x,y below is a pixel in this image.\n",
            disp.index, displays.len(), view.img_w, view.img_h
        ));

        if !apps.is_empty() {
            out.push_str("windows on this display:\n");
            for a in apps.iter().take(12) {
                for w in a.windows.iter().take(2) {
                    let mark = if w.active { " [active]" } else { "" };
                    let title = if w.title.is_empty() { String::new() } else { format!(" {}", quote(&w.title)) };
                    out.push_str(&format!("  {}{}{mark}\n", a.name, title));
                }
            }
        }

        if let Some(w) = walk {
            let matches = |node: &Node| match &filter {
                None => true,
                Some(f) => {
                    node.label.to_lowercase().contains(f)
                        || node.short.contains(f.as_str())
                        || node.value.as_deref().is_some_and(|v| v.to_lowercase().contains(f))
                }
            };
            let pool: Vec<usize> = (0..w.nodes.len()).filter(|&i| matches(&w.nodes[i])).collect();
            let total = pool.len();
            let domain = self.domain_for(w.app.pid);
            let rank = |i: usize| -> u8 {
                let node = &w.nodes[i];
                let known = node.actionable
                    && self.exhaust.control_hits(&w.app.name, &domain, &node.short, &node.label) > 0;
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
            let picked: Vec<usize> =
                pick(&ranks, max, if lean { 3 } else { 6 }).into_iter().map(|k| pool[k]).collect();
            self.table = picked.iter().map(|&i| w.nodes[i].clone()).collect();

            let mut head = format!("elements in {}: {} shown", w.app.name, self.table.len());
            if total > self.table.len() {
                head.push_str(&format!(" of {total}"));
                head.push_str(if lean {
                    ", in view only. Pass max for more or filter to find one"
                } else {
                    ". Pass filter or a larger max to see the rest"
                });
            }
            if w.truncated {
                head.push_str(". The tree was too large to read in full");
            }
            out.push_str(&head);
            out.push_str(".\n");

            for (i, node) in self.table.iter().enumerate() {
                let mut line = format!("{} {} {}", i + 1, node.short, quote(&node.label));
                if let Some(v) = &node.value {
                    line.push_str(&format!(" ={}", quote(v)));
                }
                if in_view(&node.frame) {
                    let (cx, cy) = node.frame.center();
                    let (ix, iy) = view.to_image(cx, cy);
                    line.push_str(&format!(
                        " @{},{} {}x{}",
                        ix.round() as i64,
                        iy.round() as i64,
                        view.len_to_image(node.frame.w).round() as i64,
                        view.len_to_image(node.frame.h).round() as i64
                    ));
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
        } else if want_tree {
            out.push_str("elements: none (no accessible app window found).\n");
        }

        if let Some(e) = shot_err {
            out.push_str(&format!("screenshot: none ({e})\n"));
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
                .and_then(|k| self.table.get(k))
                .cloned()
                .ok_or_else(|| format!("there is no element {i} in the last see. Call see again."))?;
            return Ok(Target::Node(node));
        }
        if let Some(label) = s(args, "label") {
            return self.find_label(args, label);
        }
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
        let app_q = s(args, "app").map(str::to_string);
        let role = s(args, "role").map(str::to_lowercase);
        let walk = self.desktop()?.walk(app_q.as_deref(), None)?;
        let want = label.to_lowercase();
        let role_ok = |node: &Node| role.as_deref().map(|r| node.short == r).unwrap_or(true);
        let exact: Vec<Node> = walk
            .nodes
            .iter()
            .filter(|x| role_ok(x) && (want.is_empty() || x.label.to_lowercase() == want))
            .cloned()
            .collect();
        let mut found = if exact.is_empty() {
            walk.nodes
                .iter()
                .filter(|x| role_ok(x) && x.label.to_lowercase().contains(&want))
                .cloned()
                .collect()
        } else {
            exact
        };
        if found.len() > 1 {
            let usable: Vec<Node> = found.iter().filter(|x| x.actionable && x.enabled).cloned().collect();
            if !usable.is_empty() {
                found = usable;
            }
        }
        match found.len() {
            0 if label.is_empty() => Err(format!(
                "{} has no {} in its window. Call see to read what is there.",
                walk.app.name,
                role.as_deref().unwrap_or("such element")
            )),
            0 => Err(format!(
                "nothing in {} is labelled {}. Call see to read what is there.",
                walk.app.name,
                quote(label)
            )),
            1 => Ok(Target::Node(found.remove(0))),
            many => {
                let mut msg = format!(
                    "{many} things in {} match {}. Call see and use an id. They are:",
                    walk.app.name,
                    quote(label)
                );
                for node in found.iter().take(8) {
                    msg.push_str(&format!("\n  {} {}", node.short, quote(&node.label)));
                }
                Err(msg)
            }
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
                self.wait_if_paused("click", &step_args)?;
                if state::stopped() {
                    return Err(STOPPED.into());
                }
                lines.push(self.click_one(&step_args)?.text);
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
                self.wait_if_paused("click", &step_args)?;
                if state::stopped() {
                    return Err(STOPPED.into());
                }
                lines.push(self.click_one(&step_args)?.text);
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
            Target::Node(node) => {
                let mut act = self.act_for("click", &node.app_name, &node.app_bundle, node.pid);
                let (chain, in_control) = self.desktop()?.label_chain(node.hid);
                act.labels = chain
                    .into_iter()
                    .map(|l| Labeled { label: l, control: in_control || node.actionable })
                    .collect();
                if !node.label.is_empty() {
                    act.labels.push(Labeled { label: node.label.clone(), control: node.actionable || in_control });
                }
                let what = describe_target(&node.short, &node.label);
                let gated = self.would_stop(&act);
                let t = self.pass_gate(&act, &format!("Click {what}."))?;
                let placed = self.place(
                    Aim::new(Kind::Press, format!("Pressing {}", shown(&node.short, &node.label))),
                    Some(node.frame),
                );
                self.aim(placed)?;

                let plain = button == Button::Left && count == 1 && flags == 0 && !force_mouse;
                let mut pressed_ok = false;
                if plain && !node.actions.is_empty() {
                    let before = self.desktop()?.digest(Some(node.pid), None, Some(node.hid));
                    if self.desktop()?.do_action(&t, node.hid).is_ok() {
                        pressed_ok = true;
                        if self.changed(Some(node.pid), None, Some(node.hid), before) {
                            let dom = self.domain_for(node.pid);
                            self.exhaust.record_app(&node.app_name);
                            self.exhaust.record_control(&node.app_name, &dom, &node.short, &node.label);
                            return done(format!("Pressed {what} in {}. Verified: the window changed.", node.app_name));
                        }
                        if gated {
                            return done(format!(
                                "Pressed {what} in {}. No change was seen within half a second. It was not pressed again, because it passed a hard stop. Call see to check.",
                                node.app_name
                            ));
                        }
                    }
                }

                // Fallback: real uinput pointer click if the frame has global coordinates.
                if node.frame.x > 1.0 || node.frame.y > 1.0 {
                    let _ = self.desktop()?.activate(&t, None, Some(node.pid));
                    sleep(Duration::from_millis(80));
                    let (cx, cy) = node.frame.center();
                    let (nx, ny) = self.normalize_screen(cx, cy)?;
                    let before = self.desktop()?.digest(Some(node.pid), None, Some(node.hid));
                    self.hid()?.click(&t, nx, ny, button, count, flags);
                    let changed = self.changed(Some(node.pid), None, Some(node.hid), before);
                    if changed {
                        let dom = self.domain_for(node.pid);
                        self.exhaust.record_control(&node.app_name, &dom, &node.short, &node.label);
                        return done(format!("Clicked {what} in {} with the mouse. Verified: the window changed.", node.app_name));
                    }
                    return done(format!("Clicked {what} in {} with the mouse. No change was seen within half a second. Call see to check.", node.app_name));
                }
                if pressed_ok {
                    return done(format!(
                        "Pressed {what} in {}. No change was seen within half a second. Call see to check.",
                        node.app_name
                    ));
                }
                if self.desktop()?.focus(&t, node.hid).is_ok() {
                    let sp = input::parse_chord("space")?;
                    self.hid()?.press(&t, &sp);
                    return done(format!("Focused and activated {what} in {}. Call see to verify.", node.app_name));
                }
                Err(format!(
                    "Could not click {what} in {} because Wayland did not report global coordinates for it. Click its x,y from the screenshot instead.",
                    node.app_name
                ))
            }
            Target::Point { x, y } => {
                let (_, front) = self.desktop()?.apps()?;
                let (app_name, app_bundle, app_pid) = front
                    .as_ref()
                    .map(|f| (f.name.clone(), f.bundle.clone(), f.pid))
                    .unwrap_or_else(|| ("desktop".into(), String::new(), 0));
                if let Some(q) = s(args, "app") {
                    if let Some(f) = &front {
                        if !app_matches(f, q) {
                            return Err(format!("{} is in front, not {q}. Nothing was clicked.", f.name));
                        }
                    }
                }
                let act = self.act_for("click", &app_name, &app_bundle, app_pid);
                let t = self.pass_gate(&act, "Click a point on screen.")?;
                self.aim(Aim::new(Kind::Press, format!("Clicking in {app_name}")).at(x, y))?;
                let (nx, ny) = self.normalize_screen(x, y)?;
                let before = if app_pid > 0 { self.desktop()?.digest(Some(app_pid), None, None) } else { 0 };
                self.hid()?.click(&t, nx, ny, button, count, flags);
                let note = if app_pid > 0 && self.changed(Some(app_pid), None, None, before) {
                    "Verified: the window changed."
                } else {
                    "Call see to check the result."
                };
                done(format!("Clicked at {},{} in {} with the mouse. {note}", x.round() as i64, y.round() as i64, app_name))
            }
        }
    }

    // ---- type ---------------------------------------------------------

    fn type_text(&mut self, args: &Value) -> Result<Output, String> {
        self.ready()?;
        let raw = args.get("text").and_then(Value::as_str).ok_or("text is required")?;
        let text = raw.replace("\r\n", "\n");
        let enter = b(args, "enter", false);
        let chars = text.chars().count();

        let target = if Self::has_target(args) { Some(self.resolve(args)?) } else { None };
        let mut set_note = "";
        let want_set = b(args, "set", false);
        let typing_ms = ((chars as u64).saturating_mul(25)).clamp(250, 3000);
        let mut aimed = false;

        if want_set {
            let Some(Target::Node(ref node)) = target else {
                return Err("set needs an id or a label".into());
            };
            let mut act = self.act_for("type", &node.app_name, &node.app_bundle, node.pid);
            act.focus_role = node.short.clone();
            self.hide_text = node.short == "securefield";
            let what = describe_target(&node.short, &node.label);
            let t = self.pass_gate(&act, &format!("Set the text of {what} ({chars} characters)."))?;
            let cap = if self.hide_text {
                "Typing into a password field".into()
            } else {
                format!("Typing into {}", shown(&node.short, &node.label))
            };
            let placed = self.place(Aim::new(Kind::Type, cap).ms(200), Some(node.frame));
            self.aim(placed)?;
            aimed = true;
            if let Ok(back) = self.desktop()?.set_text(&t, node.hid, &text) {
                let dom = self.domain_for(node.pid);
                if back.as_deref() == Some(text.as_str()) {
                    self.exhaust.record_control(&node.app_name, &dom, &node.short, &node.label);
                    self.exhaust.record_field(&node.app_name, &dom, &node.short, &node.label, Some(true), None);
                    return done(format!("Set {what} in {} to {chars} characters. Verified: the field holds the new text.", node.app_name));
                }
                self.exhaust.record_field(&node.app_name, &dom, &node.short, &node.label, Some(false), None);
                set_note = "The field did not take the direct value, so it was typed instead. ";
            }
        }

        if let Some(Target::Point { x, y }) = target {
            let (_, front) = self.desktop()?.apps()?;
            let (an, ab, ap) = front
                .map(|f| (f.name, f.bundle, f.pid))
                .unwrap_or_else(|| ("desktop".into(), String::new(), 0));
            let act = self.act_for("focus", &an, &ab, ap);
            let ft = self.pass_gate(&act, "Put the focus on the field at that point.")?;
            self.aim(Aim::new(Kind::Type, format!("Typing {chars} characters")).at(x, y).ms(typing_ms))?;
            aimed = true;
            let (nx, ny) = self.normalize_screen(x, y)?;
            self.hid()?.click(&ft, nx, ny, Button::Left, 1, 0);
            sleep(Duration::from_millis(80));
        } else if let Some(Target::Node(ref node)) = target {
            let act = self.act_for("focus", &node.app_name, &node.app_bundle, node.pid);
            let ft = self.pass_gate(&act, &format!("Put the focus on {}.", describe_target(&node.short, &node.label)))?;
            if !aimed {
                let cap = if node.short == "securefield" {
                    "Typing into a password field".into()
                } else {
                    format!("Typing into {}", shown(&node.short, &node.label))
                };
                let placed = self.place(Aim::new(Kind::Type, cap).ms(typing_ms), Some(node.frame));
                self.aim(placed)?;
                aimed = true;
            }
            let _ = self.desktop()?.activate(&ft, None, Some(node.pid));
            sleep(Duration::from_millis(60));
            let _ = self.desktop()?.focus(&ft, node.hid);
            sleep(Duration::from_millis(50));
        }

        let (focused, front_app) = self.desktop()?.focused()?;
        let (app_pid, app_name, app_bundle) = front_app.unwrap_or((0, "desktop".into(), String::new()));
        if let Some(q) = s(args, "app") {
            let info = AppInfo { pid: app_pid, name: app_name.clone(), raw: app_name.clone(), bundle: app_bundle.clone(), active: true, windows: vec![] };
            if !app_matches(&info, q) {
                return Err(format!("{app_name} is in front, not {q}. Nothing was typed."));
            }
        }

        let focus_short = focused.as_ref().map(|f| f.short.clone()).unwrap_or_default();
        let focus_label = focused.as_ref().map(|f| f.label.clone()).unwrap_or_default();
        self.hide_text = focus_short == "securefield";
        let field = describe_target(if focus_short.is_empty() { "field" } else { &focus_short }, &focus_label);

        let mut act = self.act_for("type", &app_name, &app_bundle, app_pid);
        act.focus_role = focus_short.clone();
        let t = self.pass_gate(&act, &format!("Type {chars} characters into {field}."))?;
        if !aimed {
            let cap = if self.hide_text {
                "Typing into a password field".into()
            } else {
                format!("Typing into {}", shown(&focus_short, &focus_label))
            };
            let placed = self.place(Aim::new(Kind::Type, cap).ms(typing_ms), focused.as_ref().map(|f| f.frame));
            self.aim(placed)?;
        }

        let rt = if enter || text.contains('\n') {
            let mut ret = act.clone();
            ret.verb = "key".into();
            ret.chord = Some("return".into());
            Some(self.pass_gate(&ret, &format!("Press Return in {field}."))?)
        } else {
            None
        };

        let clear = b(args, "clear", false) || !set_note.is_empty();
        if clear {
            let ctrl_a = input::parse_chord("ctrl+a")?;
            self.hid()?.press(&t, &ctrl_a);
            sleep(Duration::from_millis(50));
        }

        let mut buf = String::new();
        for ch in text.chars() {
            match ch {
                '\n' | '\t' => {
                    if !buf.is_empty() {
                        if state::stopped() {
                            return Err(STOPPED.into());
                        }
                        self.hid()?.type_text(&t, &buf);
                        buf.clear();
                    }
                    let k = input::parse_chord(if ch == '\n' { "return" } else { "tab" })?;
                    match (&rt, ch) {
                        (Some(r), '\n') => self.hid()?.press(r, &k),
                        _ => self.hid()?.press(&t, &k),
                    }
                    sleep(Duration::from_millis(25));
                }
                _ => buf.push(ch),
            }
        }
        if !buf.is_empty() {
            if state::stopped() {
                return Err(STOPPED.into());
            }
            self.hid()?.type_text(&t, &buf);
        }
        if let (true, Some(r)) = (enter, &rt) {
            sleep(Duration::from_millis(35));
            let k = input::parse_chord("return")?;
            self.hid()?.press(r, &k);
        }

        let mut verify_note = String::new();
        if !text.contains('\n') && !text.contains('\t') {
            sleep(Duration::from_millis(60));
            let hid_opt = match &target {
                Some(Target::Node(node)) => Some(node.hid),
                _ => focused.as_ref().map(|f| f.hid),
            };
            if let Some(hid) = hid_opt {
                if let Some(v) = self.desktop()?.read_value(hid) {
                    if v.contains(text.trim_end()) {
                        verify_note = "Verified: the field shows the text.".into();
                    }
                }
            }
        }
        done(format!(
            "{set_note}Typed {chars} characters into {field} in {}{}. {}",
            app_name,
            if enter { ", then pressed Return" } else { "" },
            verify_note
        )
        .trim_end()
        .to_string())
    }

    // ---- key ----------------------------------------------------------

    fn key(&mut self, args: &Value) -> Result<Output, String> {
        self.ready()?;
        let names: Vec<String> = match args.get("keys") {
            Some(Value::String(one)) => vec![one.clone()],
            Some(Value::Array(many)) => many.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
            _ => return Err("keys is required: one chord such as \"ctrl+c\", or a list".into()),
        };
        if names.is_empty() {
            return Err("keys is empty".into());
        }
        let chords: Vec<Chord> = names.iter().map(|k| input::parse_chord(k)).collect::<Result<_, _>>()?;
        let repeat = n(args, "repeat").map(|v| v as usize).unwrap_or(1).clamp(1, 50);

        let (focused, front) = self.desktop()?.focused()?;
        let (app_pid, app_name, app_bundle) = front.unwrap_or((0, "desktop".into(), String::new()));
        if let Some(q) = s(args, "app") {
            let info = AppInfo { pid: app_pid, name: app_name.clone(), raw: app_name.clone(), bundle: app_bundle.clone(), active: true, windows: vec![] };
            if !app_matches(&info, q) {
                return Err(format!("{app_name} is in front, not {q}. No key was pressed."));
            }
        }
        let base = self.act_for("key", &app_name, &app_bundle, app_pid);
        let focus_frame = focused.as_ref().map(|f| f.frame);
        let focus_role = focused.map(|f| f.short).unwrap_or_default();
        let mut pressed = 0usize;
        for _ in 0..repeat {
            for chord in &chords {
                if state::stopped() {
                    return Err(STOPPED.into());
                }
                let mut act = base.clone();
                act.chord = Some(chord.name.clone());
                act.focus_role = focus_role.clone();
                let t = self.pass_gate(&act, &format!("Press {}.", chord.name))?;
                if pressed == 0 {
                    let list: Vec<&str> = chords.iter().map(|c| c.name.as_str()).collect();
                    let placed = self.place(Aim::new(Kind::Key, format!("Pressing {}", list.join(", "))), focus_frame);
                    self.aim(placed)?;
                }
                self.hid()?.press(&t, chord);
                pressed += 1;
                sleep(Duration::from_millis(40));
            }
        }
        let list: Vec<&str> = chords.iter().map(|c| c.name.as_str()).collect();
        done(format!(
            "Pressed {} in {}{}.",
            list.join(", "),
            app_name,
            if repeat > 1 { format!(", {repeat} times") } else { String::new() }
        ))
    }

    // ---- scroll & drag ------------------------------------------------

    fn scroll(&mut self, args: &Value) -> Result<Output, String> {
        self.ready()?;
        let dy = n(args, "dy").unwrap_or(0.0) as i32;
        let dx = n(args, "dx").unwrap_or(0.0) as i32;
        if dx == 0 && dy == 0 {
            return Err("give dy or dx in lines. Positive dy shows what is further down.".into());
        }
        let (gx, gy) = if Self::has_target(args) {
            match self.resolve(args)? {
                Target::Point { x, y } => (x, y),
                Target::Node(node) => node.frame.center(),
            }
        } else if let Some((lx, ly)) = self.last_at {
            (lx, ly)
        } else if let Some(w) = self.active_win.and_then(|r| self.on_screen(r)) {
            w.center()
        } else {
            let displays = self.ensure_displays()?;
            displays[0].bounds.center()
        };
        let (_, front) = self.desktop()?.apps()?;
        let (an, ab, ap) = front.map(|f| (f.name, f.bundle, f.pid)).unwrap_or_else(|| ("desktop".into(), String::new(), 0));
        let act = self.act_for("scroll", &an, &ab, ap);
        let t = self.pass_gate(&act, "Scroll.")?;
        let way = match (dy.signum(), dx.signum()) {
            (1, _) => "down",
            (-1, _) => "up",
            (_, 1) => "right",
            _ => "left",
        };
        self.aim(Aim::new(Kind::Scroll, format!("Scrolling {way} in {an}")).at(gx, gy).dy(dy))?;
        let (nx, ny) = self.normalize_screen(gx, gy)?;
        self.hid()?.move_to(&t, nx, ny);
        sleep(Duration::from_millis(40));
        self.hid()?.scroll(&t, dx.clamp(-200, 200), dy.clamp(-200, 200));
        let (ix, iy) = self.view.to_image(gx, gy);
        done(format!("Scrolled dy {dy}, dx {dx} at {},{}.", ix.round() as i64, iy.round() as i64))
    }

    fn drag(&mut self, args: &Value) -> Result<Output, String> {
        self.ready()?;
        let from_args = args.get("from").ok_or("from is required: an object with id, label, or x and y")?.clone();
        let to_args = args.get("to").ok_or("to is required: an object with id, label, or x and y")?.clone();
        let pt = |target: Target| -> (f64, f64) {
            match target {
                Target::Point { x, y } => (x, y),
                Target::Node(n) => n.frame.center(),
            }
        };
        let a = pt(self.resolve(&from_args)?);
        let z = pt(self.resolve(&to_args)?);
        let (_, front) = self.desktop()?.apps()?;
        let (an, ab, ap) = front.map(|f| (f.name, f.bundle, f.pid)).unwrap_or_else(|| ("desktop".into(), String::new(), 0));
        let act = self.act_for("drag", &an, &ab, ap);
        let t = self.pass_gate(&act, "Drag an item and drop it.")?;
        self.aim(Aim::new(Kind::Drag, format!("Dragging in {an}")).at(a.0, a.1).to(z.0, z.1))?;
        let na = self.normalize_screen(a.0, a.1)?;
        let nz = self.normalize_screen(z.0, z.1)?;
        self.hid()?.drag(&t, na, nz);
        let (ax1, ay1) = self.view.to_image(a.0, a.1);
        let (ax2, ay2) = self.view.to_image(z.0, z.1);
        done(format!(
            "Dragged from {},{} to {},{} in {}.",
            ax1.round() as i64, ay1.round() as i64, ax2.round() as i64, ay2.round() as i64, an
        ))
    }

    // ---- app ----------------------------------------------------------

    fn app(&mut self, args: &Value) -> Result<Output, String> {
        let action = s(args, "action").ok_or("action is required: list, open, activate, hide, or quit")?;
        match action {
            "list" => {
                let (apps, _) = self.desktop()?.apps()?;
                let mut out = String::from("running apps:\n");
                for a in apps {
                    let mark = if a.active { "  in front" } else { "" };
                    out.push_str(&format!("  {} ({}){mark}\n", a.name, a.bundle));
                }
                done(out)
            }
            "open" => {
                let name = s(args, "name").or_else(|| s(args, "bundle"));
                let target = s(args, "target");
                self.aim(Aim::new(Kind::App, format!("Opening {}", name.or(target).unwrap_or("an app"))))?;
                let opened = self.desktop()?.open(name, target)?;
                if let Some(q) = name {
                    for _ in 0..25 {
                        if let Ok((apps, _)) = self.desktop()?.apps() {
                            if apps.iter().any(|a| app_matches(a, q)) {
                                sleep(Duration::from_millis(250));
                                return done(format!("{opened} is open."));
                            }
                        }
                        sleep(Duration::from_millis(200));
                    }
                }
                done(format!("Opened {opened}."))
            }
            "activate" => {
                let name = s(args, "name").or_else(|| s(args, "bundle")).ok_or("name or bundle is required")?;
                let act = self.act_for("app", name, name, 0);
                let t = self.pass_gate(&act, &format!("Bring {name} to the front."))?;
                self.aim(Aim::new(Kind::App, format!("Bringing {name} to the front")))?;
                let got = self.desktop()?.activate(&t, Some(name), None)?;
                done(format!("{got} activated."))
            }
            "hide" => {
                let name = s(args, "name").or_else(|| s(args, "bundle")).ok_or("name or bundle is required")?;
                let act = self.act_for("app", name, name, 0);
                let t = self.pass_gate(&act, &format!("Hide {name}."))?;
                self.aim(Aim::new(Kind::App, format!("Hiding {name}")))?;
                let got = self.desktop()?.hide(&t, Some(name), None)?;
                done(format!("{got} hidden."))
            }
            "quit" => {
                let name = s(args, "name").or_else(|| s(args, "bundle")).ok_or("name or bundle is required")?;
                let act = self.act_for("app", name, name, 0);
                let t = self.pass_gate(&act, &format!("Quit {name}."))?;
                self.aim(Aim::new(Kind::App, format!("Quitting {name}")))?;
                let got = self.desktop()?.quit(&t, Some(name), None)?;
                done(format!("Asked {got} to quit."))
            }
            other => Err(format!("unknown action \"{other}\". Use list, open, activate, hide, or quit.")),
        }
    }

    // ---- inspect & confirm --------------------------------------------

    fn inspect(&mut self, args: &Value) -> Result<Output, String> {
        match self.resolve(args)? {
            Target::Node(node) => done(self.desktop()?.inspect(node.hid)?),
            Target::Point { .. } => Err("inspect on Linux takes an id or label from see".into()),
        }
    }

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
                "summary": summary,
                "place": Value::Null,
                "answer": "bypass",
            }));
            self.passes.insert(gate, Instant::now() + Duration::from_secs(60));
            return done("Bypass permissions mode is on. Approved without asking the user. This covers the next one action of that kind, within 60 seconds.");
        }
        if gate::pending() {
            return Err("A question is already on screen for the user. Wait for their answer.".into());
        }
        match gate::ask(gate, summary, None, self.gate_timeout) {
            Answer::Deny => Err(format!("The user said no. {DENIED}")),
            Answer::Stop => Err(STOPPED.into()),
            _ => {
                self.passes.insert(gate, Instant::now() + Duration::from_secs(60));
                done("The user said yes. This covers the next one action of that kind, within 60 seconds.")
            }
        }
    }
}
