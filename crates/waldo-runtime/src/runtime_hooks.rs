//! Host hooks that wire Waldo's overlay, pause and play, steering,
//! ScreenCaptureKit screenshots, and run traces into `waldo-core`.

use crate::overlay::{self, Aim, Kind, Shot};
use crate::{driver, state, trace};
use serde_json::{json, Value};
use std::thread::sleep;
use std::time::{Duration, Instant};
use waldo_core::exec::Output;
use waldo_core::hooks::{ActionHint, ActionKind, CaptureReq, GateEvent, Hooks};

const STOPPED: &str = "Stopped by the user. Nothing was done. Do not retry and do not look for \
another way. Tell the user you have stopped and wait. They resume with `waldo resume`.";

const PAUSED_ACT: &str = "The user paused you, then pressed play. The screen may have changed while you \
were paused, so this act was not done. Call see first to check what is on screen now.";

const PAUSED_NOW: &str = "The user paused you before this happened. Nothing was done. Your next call waits \
until they press play. Call see first when you carry on.";

fn paused_after(done: &str) -> String {
    format!(
        "The user paused you after {done}. The rest was not done. Your next call waits until they press \
play. Call see first when you carry on."
    )
}

fn is_act(tool: &str, args: &Value) -> bool {
    matches!(tool, "click" | "type" | "key" | "scroll" | "drag")
        || (tool == "app"
            && args
                .get("action")
                .and_then(Value::as_str)
                .map(str::trim)
                .is_some_and(|a| !a.is_empty() && a != "list"))
}

fn to_overlay_kind(kind: ActionKind) -> Kind {
    match kind {
        ActionKind::Press => Kind::Press,
        ActionKind::Type => Kind::Type,
        ActionKind::Key => Kind::Key,
        ActionKind::Scroll => Kind::Scroll,
        ActionKind::Drag => Kind::Drag,
        ActionKind::App => Kind::App,
    }
}

fn to_overlay_aim(hint: &ActionHint) -> Aim {
    let mut aim = Aim::new(to_overlay_kind(hint.kind), hint.text.clone());
    if let Some(frame) = hint.frame {
        aim = aim.on(Some(frame));
    } else if let Some((x, y)) = hint.at {
        aim = aim.at(x, y);
    }
    if let Some((x, y)) = hint.to {
        aim = aim.to(x, y);
    }
    if let Some(ms) = hint.ms {
        aim = aim.ms(ms);
    }
    if let Some(dy) = hint.dy {
        aim = aim.dy(dy);
    }
    aim
}

/// Bridges `waldo_core::exec::Executor` to Waldo's overlay, pause/play,
/// steering, ScreenCaptureKit capture, and trace recorder.
#[derive(Default)]
pub struct RuntimeHooks;

impl RuntimeHooks {
    pub fn new() -> RuntimeHooks {
        RuntimeHooks
    }

    fn wait_if_paused(&self, tool: &str, args: &Value) -> Result<(), String> {
        if !state::paused() {
            return Ok(());
        }
        overlay::waiting();
        let started = Instant::now();
        while state::paused() {
            if state::stopped() {
                return Err(STOPPED.into());
            }
            // Another app's AI gets its answer before its client gives up on the call.
            if driver::active() && started.elapsed() > driver::PAUSE_WAIT {
                return Err(driver::PAUSED_HANDBACK.into());
            }
            if started.elapsed() > state::PAUSE_LIMIT {
                return Err(state::PAUSED_TOO_LONG.into());
            }
            sleep(Duration::from_millis(200));
        }
        if is_act(tool, args) {
            return Err(PAUSED_ACT.into());
        }
        Ok(())
    }
}

impl Hooks for RuntimeHooks {
    fn on_call_start(&mut self, tool: &str, _args: &Value) {
        driver::call_arrives();
        overlay::touch(tool);
    }

    fn before_dispatch(&mut self, tool: &str, args: &Value) -> Result<(), String> {
        driver::call_starts(tool, args)?;
        self.wait_if_paused(tool, args)
    }

    fn before_action(&mut self, hint: &ActionHint) -> Result<(), String> {
        let aim = to_overlay_aim(hint);
        overlay::aim(&aim);
        if state::stopped() {
            return Err(STOPPED.into());
        }
        if state::paused() {
            return Err(PAUSED_NOW.into());
        }
        Ok(())
    }

    fn check_interrupt(&mut self, progress: &str) -> Option<String> {
        if state::paused() {
            return Some(paused_after(progress));
        }
        None
    }

    fn on_gate(&mut self, event: GateEvent<'_>) {
        match event {
            GateEvent::Opening => overlay::gate(true),
            GateEvent::Closing => overlay::gate(false),
            GateEvent::Answered { gate, summary, place, answer } => {
                trace::event(
                    "human.gate",
                    json!({ "gate": gate, "summary": summary, "place": place, "answer": answer }),
                );
            }
        }
    }

    fn capture_screen(
        &mut self,
        req: &CaptureReq,
        fallback: &mut dyn FnMut() -> Result<(), String>,
    ) -> Option<Result<(), String>> {
        let shot = Shot {
            display: req.display,
            rect: req.rect,
            width: req.width,
            height: req.height,
            cursor: req.cursor,
            path: req.path.clone(),
        };
        Some(overlay::shoot(&shot, fallback))
    }

    fn ignore_window_owner(&self) -> Option<&str> {
        Some(overlay::NAME)
    }

    fn on_call_end(
        &mut self,
        tool: &str,
        args: &Value,
        out: &mut Output,
        elapsed_ms: u64,
        hide_text: bool,
        aimed: bool,
    ) {
        // The person steered while this call ran or waited: the AI reads it now.
        // Under `waldo do` with an agent's CLI, Waldo hands it over as a real
        // user turn instead, so the queue is left for him.
        let steers = if state::steer_by_owner() { Vec::new() } else { state::take_steers() };
        if !steers.is_empty() {
            out.text.push_str(&state::steer_message(&steers));
        }
        driver::call_ends(out);
        trace::tool(
            tool,
            args,
            &out.text,
            out.is_error,
            out.image.as_deref(),
            elapsed_ms,
            hide_text,
            &steers,
        );
        if aimed {
            overlay::result(!out.is_error, out.text.contains("Verified"));
        }
        overlay::idle();
    }
}
