//! The tools on a system other than macOS.
//!
//! When running on Android (or when `WALDO_ANDROID` is enabled), `Executor`
//! drives the native `Waldo.apk` AccessibilityService bridge over localhost.
//! Otherwise every tool answers with [`crate::MACOS_ONLY`].

use crate::android::{self, AndroidExecutor};
use serde_json::Value;

/// What one tool call returns.
pub struct Output {
    pub text: String,
    /// A JPEG the model should look at.
    pub image: Option<Vec<u8>>,
    pub is_error: bool,
}

/// Stands in for the macOS executor or drives Android via `AndroidExecutor`.
#[derive(Default)]
pub struct Executor {
    android: AndroidExecutor,
}

impl Executor {
    pub fn new() -> Executor {
        Executor {
            android: AndroidExecutor::new(),
        }
    }

    pub fn call(&mut self, tool: &str, args: &Value) -> Output {
        if android::env_enabled() {
            let out = self.android.call(tool, args);
            return Output {
                text: out.text,
                image: out.image,
                is_error: out.is_error,
            };
        }
        Output {
            text: crate::MACOS_ONLY.to_string(),
            image: None,
            is_error: true,
        }
    }
}
