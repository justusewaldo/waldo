//! What Waldo adds around the tools, built on `waldo-core`.
//!
//! Pure OS tools (`apps`, `ax`, `cf`, `ffi`, `geom`, `hooks`, `input`, `panel`,
//! `screen`, `verify`, `exhaust`, `gate`, and the core `exec::Executor`) come
//! directly from `waldo-core`. This crate layers the on-screen overlay, pause
//! and play, steering, the history, CLI harnesses, direct API runner, Android
//! bridge, and Linux backend on top.

pub use waldo_core::{exhaust, geom, hooks, MACOS_ONLY};

#[cfg(target_os = "macos")]
pub use waldo_core::{apps, ax, cf, ffi, gate, input, panel, screen, verify};

pub mod acp;
pub mod android;
pub mod connector;
pub mod direct;
pub mod discovery;
pub mod env;
pub mod forget;
pub mod google;
pub mod harness;
pub mod history;
pub mod job;
pub mod keys;
pub mod session;
pub mod spend;
pub mod state;
pub mod store;
pub mod tools;
pub mod workflows;

#[cfg(target_os = "macos")]
pub mod runtime_hooks;
#[cfg(target_os = "macos")]
pub mod driver;

#[cfg(target_os = "linux")]
#[path = "gate_linux.rs"]
pub mod gate;
#[cfg(target_os = "linux")]
#[path = "linux_input.rs"]
pub mod input;
#[cfg(target_os = "linux")]
pub mod linux_desktop;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod overlay;

#[cfg(target_os = "macos")]
pub mod exec;
#[cfg(target_os = "linux")]
#[path = "exec_linux.rs"]
pub mod exec;
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
#[path = "exec_elsewhere.rs"]
pub mod exec;
