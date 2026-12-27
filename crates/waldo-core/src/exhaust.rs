//! Exhaust: what Waldo learns from his own tool calls while one session lasts.
//! It lives in memory only, and is gone when the session is.
//!
//! Zero LLM calls and zero fuzzy guessing. Every verified `click` and `type`
//! teaches him:
//!
//! 1. **Verified controls** per `(app, domain)`: pinned at rank 0 in `see`, so
//!    controls you actually use never get pushed past the 40-element cut by
//!    sidebar or feed links.
//! 2. **Field physics** per `(app, domain, role, label)`: whether direct
//!    `AXValue` (`set`) works in 28ms, and whether the field holds default or
//!    signature text that needs clearing before typing.
//! 3. **Last regular app**: fallback when `see` is called with no `app` right
//!    after a helper window had focus.

use crate::state;
use std::collections::BTreeMap;
use std::path::PathBuf;

const MAX_CONTROLS_PER_SCOPE: usize = 64;

const INTERACTIVE_ROLES: &[&str] = &[
    "button",
    "textfield",
    "textarea",
    "combobox",
    "popup",
    "checkbox",
    "radio",
    "tab",
    "menuitem",
    "searchfield",
    "slider",
];

/// What Waldo has learned about a specific text field.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FieldMem {
    /// `Some(true)` when `AXValue` direct set stuck; `Some(false)` when the
    /// field ignored it and needed keystrokes.
    pub set_works: Option<bool>,
    /// True when the field holds pre-filled or signature text that should be
    /// cleared before typing new text.
    pub needs_clear: bool,
}

/// What one session has learned.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Exhaust {
    /// `"<app>|<domain>"` -> `"<role>:<label>"` -> verified hit count.
    pub controls: BTreeMap<String, BTreeMap<String, u32>>,
    /// `"<app>|<domain>|<role>|<label>"` -> learned field behavior.
    pub fields: BTreeMap<String, FieldMem>,
    /// Last regular app seen in front.
    pub last_app: Option<String>,
}

fn off_file() -> PathBuf {
    state::dir().join("NO_EXHAUST")
}

/// True when exhaust learning and ranking are enabled (on by default).
/// Can be overridden with `WALDO_EXHAUST=off` or `waldo exhaust off`.
pub fn enabled() -> bool {
    enabled_with(|k| std::env::var(k).ok(), off_file().exists())
}

pub fn enabled_with(env: impl Fn(&str) -> Option<String>, off_exists: bool) -> bool {
    if let Some(v) = env("WALDO_EXHAUST") {
        let v = v.trim().to_lowercase();
        if matches!(v.as_str(), "1" | "on" | "true" | "yes") {
            return true;
        }
        if matches!(v.as_str(), "0" | "off" | "false" | "no") {
            return false;
        }
    }
    !off_exists
}

/// Turns exhaust mode on or off across sessions. Returns true if changed.
pub fn set_enabled(on: bool) -> bool {
    state::set_switch(&off_file(), !on)
}

/// Extracts the domain host from a URL, or `"*"` when there is none.
pub fn extract_domain(url: Option<&str>) -> String {
    let Some(u) = url.map(str::trim).filter(|s| !s.is_empty()) else {
        return "*".into();
    };
    let rest = match u.find("://") {
        Some(idx) => &u[idx + 3..],
        None => return "*".into(),
    };
    let host_port = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host_port.split(':').next().unwrap_or("").trim().to_lowercase();
    if host.is_empty() {
        "*".into()
    } else {
        host
    }
}

/// True when `(number)` appears in a label, such as `(4) LinkedIn` or `Inbox (503)`.
fn has_badge_count(label: &str) -> bool {
    let bytes = label.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'(' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 1 && j < bytes.len() && bytes[j] == b')' {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// True when `(role, label)` is a reusable UI control worth remembering,
/// rather than a password field, a dynamic link, or a notification badge.
pub fn is_stable_control(role: &str, label: &str) -> bool {
    if !INTERACTIVE_ROLES.contains(&role) {
        return false;
    }
    let clean = label.trim();
    let count = clean.chars().count();
    if count == 0 || count > 48 || clean.contains('\n') {
        return false;
    }
    if has_badge_count(clean) {
        return false;
    }
    if clean.starts_with("Invite ") || clean.contains("Starts on ") {
        return false;
    }
    true
}

fn scope_key(app: &str, domain: &str) -> String {
    let dom = if domain.trim().is_empty() { "*" } else { domain.trim() };
    format!("{}|{}", app.trim(), dom)
}

fn control_key(role: &str, label: &str) -> String {
    format!("{}:{}", role.trim(), label.trim())
}

fn field_key(app: &str, domain: &str, role: &str, label: &str) -> String {
    let dom = if domain.trim().is_empty() { "*" } else { domain.trim() };
    format!("{}|{}|{}|{}", app.trim(), dom, role.trim(), label.trim())
}

impl Exhaust {
    /// How many times `(role, label)` has succeeded in `(app, domain)`.
    /// Returns 0 when exhaust mode is off.
    pub fn control_hits(&self, app: &str, domain: &str, role: &str, label: &str) -> u32 {
        if !enabled() {
            return 0;
        }
        let ck = control_key(role, label);
        let sk = scope_key(app, domain);
        if let Some(hits) = self.controls.get(&sk).and_then(|m| m.get(&ck)).copied() {
            if hits > 0 {
                return hits;
            }
        }
        if domain != "*" {
            let fallback = scope_key(app, "*");
            if let Some(hits) = self.controls.get(&fallback).and_then(|m| m.get(&ck)).copied() {
                return hits;
            }
        }
        0
    }

    /// Records a verified `click` or `type` on `(role, label)` in `(app, domain)`.
    pub fn record_control(&mut self, app: &str, domain: &str, role: &str, label: &str) {
        if !enabled() || !is_stable_control(role, label) {
            return;
        }
        let sk = scope_key(app, domain);
        let ck = control_key(role, label);
        let map = self.controls.entry(sk).or_default();
        if !map.contains_key(&ck) && map.len() >= MAX_CONTROLS_PER_SCOPE {
            if let Some(min_k) = map.iter().min_by_key(|(_, &v)| v).map(|(k, _)| k.clone()) {
                map.remove(&min_k);
            }
        }
        let entry = map.entry(ck).or_insert(0);
        *entry = entry.saturating_add(1);
    }

    /// Looks up learned field behavior for `(app, domain, role, label)`.
    pub fn field(&self, app: &str, domain: &str, role: &str, label: &str) -> Option<FieldMem> {
        if !enabled() {
            return None;
        }
        let fk = field_key(app, domain, role, label);
        if let Some(f) = self.fields.get(&fk) {
            return Some(f.clone());
        }
        if domain != "*" {
            let fallback = field_key(app, "*", role, label);
            if let Some(f) = self.fields.get(&fallback) {
                return Some(f.clone());
            }
        }
        None
    }

    /// Updates learned field behavior for `(app, domain, role, label)`.
    pub fn record_field(
        &mut self,
        app: &str,
        domain: &str,
        role: &str,
        label: &str,
        set_works: Option<bool>,
        needs_clear: Option<bool>,
    ) {
        if !enabled() || !is_stable_control(role, label) {
            return;
        }
        if set_works.is_none() && needs_clear.is_none() {
            return;
        }
        let fk = field_key(app, domain, role, label);
        let mem = self.fields.entry(fk).or_default();
        if let Some(sw) = set_works {
            mem.set_works = Some(sw);
        }
        if let Some(nc) = needs_clear {
            mem.needs_clear = nc;
        }
    }

    /// Remembers the last regular app so `see {}` can fall back to it when
    /// `waldo-overlay` is momentarily focused.
    pub fn record_app(&mut self, app_name: &str) {
        if !enabled() {
            return;
        }
        let name = app_name.trim();
        if name.is_empty() || name.starts_with("waldo-") {
            return;
        }
        if self.last_app.as_deref() != Some(name) {
            self.last_app = Some(name.to_string());
        }
    }

    pub fn last_app(&self) -> Option<&str> {
        if !enabled() {
            return None;
        }
        self.last_app.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_extraction_handles_urls_and_empty() {
        assert_eq!(
            extract_domain(Some("https://mail.google.com/mail/u/0/#inbox")),
            "mail.google.com"
        );
        assert_eq!(
            extract_domain(Some("http://localhost:3000/invoices?id=1")),
            "localhost"
        );
        assert_eq!(extract_domain(None), "*");
        assert_eq!(extract_domain(Some("")), "*");
    }

    #[test]
    fn stable_control_filters_dynamic_clutter() {
        assert!(is_stable_control("button", "Compose"));
        assert!(is_stable_control("textarea", "Message Body"));
        assert!(is_stable_control("button", "Discard draft (⌘⇧D)"));
        assert!(!is_stable_control("webarea", "(4) LinkedIn"));
        assert!(!is_stable_control("tab", "Inbox (503) - Example Mail"));
        assert!(!is_stable_control("securefield", "Password"));
        assert!(!is_stable_control("menuitem", "Invite Richard Lyons to connect"));
    }

    #[test]
    fn a_session_learns_and_leaves_no_file() {
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("waldo-exhaust-{}", std::process::id()));
        std::env::set_var("WALDO_HOME", &home);
        let mut ex = Exhaust::default();
        ex.record_app("Google Chrome");
        ex.record_control("Google Chrome", "mail.google.com", "button", "Compose");
        ex.record_control("Google Chrome", "mail.google.com", "button", "Compose");
        ex.record_field("Google Chrome", "mail.google.com", "textarea", "Message Body", Some(false), Some(true));
        assert_eq!(ex.control_hits("Google Chrome", "mail.google.com", "button", "Compose"), 2);
        assert_eq!(ex.field("Google Chrome", "mail.google.com", "textarea", "Message Body"), Some(FieldMem { set_works: Some(false), needs_clear: true }));
        assert_eq!(ex.last_app(), Some("Google Chrome"));
        assert_eq!(std::fs::read_dir(&home).unwrap().count(), 0, "what he learned is in memory only");

        assert!(!enabled_with(|_| Some("off".into()), false));
        assert!(enabled_with(|_| Some("on".into()), true));
        assert!(!enabled_with(|_| None, true));
        assert!(enabled_with(|_| None, false));
        let _ = std::fs::remove_dir_all(&home);
    }
}
