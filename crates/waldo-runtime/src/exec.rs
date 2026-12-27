//! The macOS executor: wraps `waldo_core::exec::Executor` with
//! [`crate::runtime_hooks::RuntimeHooks`], plus Android bridge dispatch when
//! `WALDO_ANDROID` is enabled.

use crate::runtime_hooks::RuntimeHooks;
use serde_json::Value;

pub use waldo_core::exec::Output;

pub struct Executor {
    inner: waldo_core::exec::Executor,
}

impl Default for Executor {
    fn default() -> Self {
        Self::new()
    }
}

impl Executor {
    pub fn new() -> Executor {
        Executor {
            inner: waldo_core::exec::Executor::with_hooks(Box::new(RuntimeHooks::new())),
        }
    }

    pub fn call(&mut self, tool: &str, args: &Value) -> Output {
        if crate::android::env_enabled() {
            let mut android_exec = crate::android::AndroidExecutor::new();
            let out = android_exec.call(tool, args);
            return Output {
                text: out.text,
                image: out.image,
                is_error: out.is_error,
            };
        }
        self.inner.call(tool, args)
    }
}
