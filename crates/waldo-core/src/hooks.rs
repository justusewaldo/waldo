//! Extension points for embedding `waldo-core` inside a richer host (such as
//! an on-screen overlay, pause and play controller, or trace recorder).
//!
//! By default [`crate::exec::Executor::new`] uses [`NoopHooks`], which does
//! nothing and carries zero runtime overhead.

use crate::exec::Output;
use crate::geom::Rect;
use serde_json::Value;
use std::path::PathBuf;

/// What kind of OS action is about to happen, for visual overlays or loggers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionKind {
    Press,
    Type,
    Key,
    Scroll,
    Drag,
    App,
}

/// Hint emitted immediately before an OS input or app action lands.
#[derive(Clone, Debug, PartialEq)]
pub struct ActionHint {
    pub kind: ActionKind,
    pub text: String,
    /// Center point in global screen points, if known.
    pub at: Option<(f64, f64)>,
    /// Element bounding rectangle in global screen points, if known.
    pub frame: Option<Rect>,
    /// Drag destination in global screen points, if any.
    pub to: Option<(f64, f64)>,
    /// Estimated duration in milliseconds, such as typing long text.
    pub ms: Option<u64>,
    /// Vertical scroll delta in lines, if any.
    pub dy: Option<i32>,
}

impl ActionHint {
    pub fn new(kind: ActionKind, text: impl Into<String>) -> ActionHint {
        ActionHint {
            kind,
            text: text.into(),
            at: None,
            frame: None,
            to: None,
            ms: None,
            dy: None,
        }
    }

    pub fn at(mut self, x: f64, y: f64) -> ActionHint {
        self.at = Some((x, y));
        self
    }

    pub fn on(mut self, frame: Option<Rect>) -> ActionHint {
        if let Some(f) = frame {
            self.at = Some(f.center());
            self.frame = Some(f);
        }
        self
    }

    pub fn to(mut self, x: f64, y: f64) -> ActionHint {
        self.to = Some((x, y));
        self
    }

    pub fn ms(mut self, ms: u64) -> ActionHint {
        self.ms = Some(ms);
        self
    }

    pub fn dy(mut self, dy: i32) -> ActionHint {
        self.dy = Some(dy);
        self
    }
}

/// Request to capture a display or region to `path` as a JPEG of `width` by `height` pixels.
#[derive(Clone, Debug)]
pub struct CaptureReq {
    pub display: u32,
    /// Optional sub-rectangle in that display's local points, for zoom.
    pub rect: Option<Rect>,
    pub width: u32,
    pub height: u32,
    pub cursor: bool,
    pub path: PathBuf,
}

/// Lifecycle events around a human hard-stop gate dialog.
#[derive(Clone, Debug)]
pub enum GateEvent<'a> {
    Opening,
    Closing,
    Answered {
        gate: &'a str,
        summary: &'a str,
        place: Option<&'a str>,
        answer: &'a str,
    },
}

/// Optional host hooks plugged into [`crate::exec::Executor::with_hooks`].
///
/// Every method has a no-op default, so a host only implements what it needs.
pub trait Hooks: Send {
    /// Called at the start of every top-level `Executor::call`.
    fn on_call_start(&mut self, _tool: &str, _args: &Value) {}

    /// Called before each tool dispatch, including individual steps inside `run`
    /// and batch `click`. Returning `Err(msg)` stops the act with `msg`.
    fn before_dispatch(&mut self, _tool: &str, _args: &Value) -> Result<(), String> {
        Ok(())
    }

    /// Called right before an OS mutation (click, type, key, scroll, drag, app).
    /// Returning `Err(msg)` aborts the act before any event is posted.
    fn before_action(&mut self, _hint: &ActionHint) -> Result<(), String> {
        Ok(())
    }

    /// Checked inside long loops, such as chunked typing, repeated keys, or `wait`.
    /// Returning `Some(msg)` aborts cleanly with `msg`.
    fn check_interrupt(&mut self, _progress: &str) -> Option<String> {
        None
    }

    /// Called around human gate prompts and when a gate answer is recorded.
    fn on_gate(&mut self, _event: GateEvent<'_>) {}

    /// Optional custom screen capture (for example ScreenCaptureKit excluding an overlay).
    /// Return `Some(Ok(()))` when `req.path` was written, `Some(Err(e))` on error,
    /// or `None` to fall back to the built-in `screencapture` path.
    fn capture_screen(
        &mut self,
        _req: &CaptureReq,
        _fallback: &mut dyn FnMut() -> Result<(), String>,
    ) -> Option<Result<(), String>> {
        None
    }

    /// Optional window owner name to omit from `see`'s window stack (such as `"waldo-overlay"`).
    fn ignore_window_owner(&self) -> Option<&str> {
        None
    }

    /// Called after every top-level `Executor::call` with mutable access to the output.
    fn on_call_end(
        &mut self,
        _tool: &str,
        _args: &Value,
        _out: &mut Output,
        _elapsed_ms: u64,
        _hide_text: bool,
        _aimed: bool,
    ) {
    }
}

/// Default no-op hooks with zero runtime cost.
#[derive(Default)]
pub struct NoopHooks;

impl Hooks for NoopHooks {}
