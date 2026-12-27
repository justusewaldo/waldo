//! Runtime discovery for harnesses, models, thinking capabilities, and
//! interfaces.
//!
//! Discovery is ACP-first:
//! 1. Known ACP-capable harnesses (`agy acp`, `opencode acp`, `gemini --acp`,
//!    `claude-agent-acp` / `claude-code-acp`, `codex-acp`), any `*-acp` binary
//!    on `PATH`, and any custom ACP server registered in `~/.waldo/harnesses.json`
//!    are probed via [`crate::acp::probe`] (`initialize` + `session/new` +
//!    per-model `configOptions`).
//! 2. Non-ACP local CLIs use their native structured runtime surfaces:
//!    - Claude Code: `claude auth status` + `~/.claude/cache/model-catalog/*-cc.json`
//!      (including `provider_alias_targets` and per-model `effort_levels`).
//!    - Pi (`pi`): `pi --mode rpc --no-session` (`get_available_models`).
//!    - Codex (`codex`): `codex login status`, then `model/list` from
//!      `codex app-server`, with or without `codex-acp`.
//!    - Antigravity CLI: `agy login --status`, before its ACP probe.
//! 3. Configured direct API keys probe standard `GET /v1/models` (or Gemini
//!    `GET /v1beta/models`) via sanitized `curl`.
//!
//! Results are cached in `~/Library/Application Support/Waldo/discovery.json`
//! with a 5-minute TTL and automatic invalidation whenever binaries, Claude's
//! model catalog, `keys.json`, or `harnesses.json` change on disk.

use crate::acp::{self, AcpProbeResult, AcpSpec, DiscoveredModel, ThinkingCapability};
pub use crate::connector::Login;
use crate::connector::{self, Connector};
use crate::connector::{home as home_dir, work_dir as default_workdir};
use crate::env;
use crate::harness::{Agent, Thinking};
use crate::session::{self, FileLock, PipeCapture};
use crate::{keys, state};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant, UNIX_EPOCH};

const CACHE_VERSION: u32 = 3;
const CACHE_TTL_SECS: u64 = 300;
const DEGRADED_TTL_SECS: u64 = 15;
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const CLI_PROBE_TIMEOUT: Duration = Duration::from_secs(6);
const HTTP_PROBE_TIMEOUT: Duration = Duration::from_secs(8);
const LOCK_WAIT_TIMEOUT: Duration = Duration::from_secs(12);
const MAX_PROBE_STDOUT_BYTES: usize = 4 * 1024 * 1024;
const MAX_PROBE_STDERR_BYTES: usize = 64 * 1024;

static BG_REFRESHING: AtomicBool = AtomicBool::new(false);

/// Transport interface used to talk to a harness or model provider.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InterfaceKind {
    Acp,
    CliStream,
    Rpc,
    DirectHttp,
}

impl InterfaceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            InterfaceKind::Acp => "acp",
            InterfaceKind::CliStream => "cli_stream",
            InterfaceKind::Rpc => "rpc",
            InterfaceKind::DirectHttp => "direct_http",
        }
    }
}

/// One harness discovered at runtime.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscoveredHarness {
    pub id: String,
    pub brand: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub interface: InterfaceKind,
    pub discovery_source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bin: Option<String>,
    #[serde(default)]
    pub acp_args: Vec<String>,
    /// Environment variables its runs must not see.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drop_env: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub ready: bool,
    /// What the AI's own command said about its login. None: it did not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_in: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_thinking: Option<String>,
    #[serde(default)]
    pub modes: Vec<String>,
    #[serde(default)]
    pub auth_methods: Vec<String>,
    #[serde(default)]
    pub aliases: BTreeMap<String, String>,
    #[serde(default)]
    pub models: Vec<DiscoveredModel>,
    #[serde(default)]
    pub variant_models: Vec<DiscoveredModel>,
}

impl DiscoveredHarness {
    /// Models shown in pickers (curated `main` models first; falls back to all
    /// emitted models if none were tagged `main`).
    pub fn picker_models(&self) -> Vec<DiscoveredModel> {
        let main: Vec<DiscoveredModel> = self
            .models
            .iter()
            .filter(|m| m.section.is_empty() || m.section == "main")
            .cloned()
            .collect();
        if !main.is_empty() {
            main
        } else {
            self.models.clone()
        }
    }

    /// Finds a model or variant by ID (case-insensitive).
    pub fn find_model(&self, model_id: &str) -> Option<&DiscoveredModel> {
        self.models
            .iter()
            .chain(self.variant_models.iter())
            .find(|m| m.id.eq_ignore_ascii_case(model_id))
    }

    /// Resolves a thinking capability for `model_id` from discovered metadata.
    pub fn thinking_for_model(&self, model_id: &str) -> Option<ThinkingCapability> {
        if let Some(m) = self.find_model(model_id) {
            return Some(m.thinking.clone());
        }
        // Check if `model_id` is a tier-suffixed variant of a known base model.
        let bases: Vec<String> = self.models.iter().map(|m| m.id.clone()).collect();
        if let Some((base, level)) = acp::split_tier_suffix(model_id, &bases) {
            return Some(ThinkingCapability::BakedInModelId {
                base_model: base.to_string(),
                level: level.to_string(),
            });
        }
        None
    }

    /// True when Waldo knows how to run a task on it.
    pub fn runs(&self) -> bool {
        self.interface == InterfaceKind::Acp || connector::added(&self.id).is_some()
    }

    /// Builds an [`AcpSpec`] when this harness speaks ACP.
    pub fn acp_spec(&self) -> Option<AcpSpec> {
        if self.interface != InterfaceKind::Acp {
            return None;
        }
        let bin = PathBuf::from(self.bin.as_deref()?);
        let cwd = self.cwd.as_deref().map(PathBuf::from).unwrap_or_else(default_workdir);
        Some(AcpSpec {
            bin,
            args: self.acp_args.clone(),
            cwd,
            drop_env: self.drop_env.clone(),
            probe_model_capabilities: false,
        })
    }
}

/// Snapshot persisted to `discovery.json`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscoverySnapshot {
    pub version: u32,
    pub fetched_at: u64,
    pub fingerprint: String,
    pub degraded: bool,
    pub harnesses: Vec<DiscoveredHarness>,
}

/// Optional user-registered custom ACP harness in `~/.waldo/harnesses.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CustomHarnessConfig {
    pub id: String,
    #[serde(default)]
    pub brand: Option<String>,
    pub bin: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    /// Environment variables its runs must not see, such as an API key that
    /// would bill the person and not use their plan.
    #[serde(default)]
    pub drop_env: Vec<String>,
}

/// Where cached runtime discovery lives.
pub fn cache_file() -> PathBuf {
    state::dir().join("discovery.json")
}

fn lock_file() -> PathBuf {
    state::dir().join("discovery.lock")
}

/// Runs a short-lived probe subprocess in its own process group with a hard
/// wall-clock timeout and bounded stdout/stderr capture so no probe can hang
/// or leak grandchildren.
fn run_command_timeout(
    cmd: &mut Command,
    stdin_bytes: Option<&[u8]>,
    timeout: Duration,
) -> Result<(ExitStatus, Vec<u8>, Vec<u8>), String> {
    cmd.process_group(0);
    cmd.stdin(if stdin_bytes.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let pgid = child.id() as i32;
    let stdout_cap = child
        .stdout
        .take()
        .map(|s| PipeCapture::spawn(s, MAX_PROBE_STDOUT_BYTES));
    let stderr_cap = child
        .stderr
        .take()
        .map(|s| PipeCapture::spawn(s, MAX_PROBE_STDERR_BYTES));

    if let Some(bytes) = stdin_bytes {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(bytes);
        }
    }

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    break None;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(_) => break None,
        }
    };

    match status {
        Some(st) => {
            if session::group_alive(pgid) {
                session::terminate_child_group(&mut child, pgid, Duration::ZERO, Duration::from_millis(80));
            }
            let out = stdout_cap
                .map(|c| c.collect(Duration::from_millis(100)))
                .unwrap_or_default();
            let err = stderr_cap
                .map(|c| c.collect(Duration::from_millis(100)))
                .unwrap_or_default();
            Ok((st, out, err))
        }
        None => {
            session::terminate_child_group(&mut child, pgid, Duration::ZERO, Duration::from_millis(150));
            Err(format!("timed out after {}s", timeout.as_secs()))
        }
    }
}

/// Optional user file registering extra ACP harnesses (`~/.waldo/harnesses.json`).
pub fn custom_harnesses_file() -> PathBuf {
    crate::store::dir().join("harnesses.json")
}

fn search_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    for extra in install_dirs(&home_dir()) {
        if !dirs.iter().any(|d| d == &extra) {
            dirs.push(extra);
        }
    }
    // A test must not start an AI that is on a developer's own computer.
    if cfg!(test) {
        dirs.retain(|d| d.starts_with(std::env::temp_dir()));
    }
    dirs
}

/// Where installers put a command: the AIs' own, Homebrew on both kinds of
/// Mac, and npm under each common way to install Node. An app opened from
/// Finder has none of these on its PATH.
fn install_dirs(home: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = [
        ".local/bin",
        ".claude/local",
        ".opencode/bin",
        ".npm-global/bin",
        ".bun/bin",
        ".volta/bin",
        ".asdf/shims",
        ".local/share/mise/shims",
        "Library/pnpm",
    ]
    .iter()
    .map(|d| home.join(d))
    .collect();
    dirs.push("/opt/homebrew/bin".into());
    dirs.push("/usr/local/bin".into());
    // nvm and fnm keep one folder per Node version. The newest comes first.
    for (versions, bin) in [
        (".nvm/versions/node", "bin"),
        ("Library/Application Support/fnm/node-versions", "installation/bin"),
        (".local/share/fnm/node-versions", "installation/bin"),
    ] {
        let mut found: Vec<(Vec<u32>, PathBuf)> = std::fs::read_dir(home.join(versions))
            .map(|list| list.flatten().map(|e| (version_of(&e.file_name().to_string_lossy()), e.path().join(bin))).collect())
            .unwrap_or_default();
        found.sort_by(|a, b| b.0.cmp(&a.0));
        dirs.extend(found.into_iter().map(|(_, d)| d));
    }
    dirs
}

/// `v24.1.0` as numbers, so 24 sorts after 9.
fn version_of(name: &str) -> Vec<u32> {
    name.trim_start_matches('v').split('.').map(|n| n.parse().unwrap_or(0)).collect()
}

/// True for a file this person can run.
fn runs(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Finds an executable command on `PATH` and common macOS install directories.
pub fn find_binary(name: &str) -> Option<PathBuf> {
    let as_path = Path::new(name);
    if as_path.is_absolute() && as_path.is_file() {
        return Some(as_path.to_path_buf());
    }
    search_dirs().into_iter().map(|d| d.join(name)).find(|p| runs(p))
}

// ---- Is it signed in? -------------------------------------------------------

/// Runs the AI's own status command, without the API keys a run drops. It
/// also returns what the command printed.
fn ask_login(agent: Agent, bin: &Path) -> (Login, String) {
    ask(agent.connector(), bin)
}

#[allow(clippy::disallowed_methods)] // asks the AI's command whether it is signed in
fn ask(c: &Connector, bin: &Path) -> (Login, String) {
    if c.status_args.is_empty() {
        return (Login::Unsure, String::new());
    }
    let mut cmd = Command::new(bin);
    cmd.args(c.status_args);
    for key in c.drop_env {
        cmd.env_remove(key);
    }
    env::sanitize_command(&mut cmd);
    let Ok((_, out, err)) = run_command_timeout(&mut cmd, None, CLI_PROBE_TIMEOUT) else {
        return (Login::Unsure, String::new());
    };
    let out = String::from_utf8_lossy(&out);
    let said = format!("{out}\n{}", String::from_utf8_lossy(&err));
    ((c.login)(&out, &said), said)
}

/// Makes sure Waldo has looked at the AIs on this Mac once, so a pick rests
/// on what is signed in. The first look takes a few seconds.
pub fn look_once() {
    if load_cached().is_none() {
        let _ = discover(false);
    }
}

/// Why this AI cannot run on its login, or None when it can or may. A person
/// may have signed in since the last look, so an old "signed out" is asked again.
pub fn login_problem(agent: Agent, bin: &Path) -> Option<String> {
    let snap = load_cached()?;
    let h = snap.harnesses.iter().find(|h| h.id == agent.id())?;
    if h.signed_in != Some(false) {
        return None;
    }
    if state::unix_seconds().saturating_sub(snap.fetched_at) < DEGRADED_TTL_SECS {
        return h.status_error.clone();
    }
    match ask_login(agent, bin).0 {
        Login::Out(why) => Some(why),
        _ => None,
    }
}

/// Scans `PATH` and standard install folders for standalone `*-acp` binaries.
fn find_extra_acp_binaries(skip: &HashSet<String>) -> Vec<(String, PathBuf)> {
    let mut found = Vec::new();
    let mut seen: HashSet<String> = skip.clone();
    for dir in search_dirs() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.ends_with("-acp") || seen.contains(&name) {
                continue;
            }
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let Ok(meta) = std::fs::metadata(&path) else { continue };
                if meta.permissions().mode() & 0o111 == 0 {
                    continue;
                }
            }
            seen.insert(name.clone());
            found.push((name, path));
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

/// The AIs the person listed, or what is wrong with the file.
fn load_custom_harnesses() -> Result<Vec<CustomHarnessConfig>, String> {
    let Ok(text) = std::fs::read_to_string(custom_harnesses_file()) else {
        return Ok(Vec::new());
    };
    let list: Vec<CustomHarnessConfig> = serde_json::from_str(&text).map_err(|e| format!("Waldo cannot read it: {e}."))?;
    match list.iter().find(|c| Agent::parse(&c.id).is_some() || connector::added(&c.id).is_some()) {
        Some(c) => Err(format!("Waldo already has an AI that goes by \"{}\". Give yours another id.", c.id)),
        None => Ok(list),
    }
}

/// An ACP server the person added. It may leave out its models: then a run
/// uses whatever it runs on by itself.
fn probe_listed(id: &str, brand: &str, name: &str, spec: AcpSpec) -> DiscoveredHarness {
    let mut h = probe_acp_harness(id, brand, name, spec, InterfaceKind::Acp);
    // The name the person gave it, whatever the agent calls itself.
    h.name = brand.to_string();
    if h.status_error.as_deref() == Some(acp::NO_MODELS) {
        h.ready = true;
        h.status_error = None;
    }
    h
}

/// An entry that says why something in `harnesses.json` cannot run.
fn not_listed(id: &str, brand: &str, why: String) -> DiscoveredHarness {
    let spec = AcpSpec { bin: custom_harnesses_file(), args: Vec::new(), cwd: default_workdir(), drop_env: Vec::new(), probe_model_capabilities: false };
    harness_from_probe(id, brand, brand, spec, InterfaceKind::Acp, Err(why))
}

fn mtime_secs(path: &Path) -> u64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn fnv1a64(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

fn compute_fingerprint() -> String {
    let mut parts = Vec::new();
    for name in [
        "agy",
        "claude",
        "claude-agent-acp",
        "claude-code-acp",
        "opencode",
        "codex",
        "codex-acp",
        "gemini",
        "pi",
    ] {
        if let Some(p) = find_binary(name) {
            parts.push(format!("{name}:{}@{}", p.display(), mtime_secs(&p)));
        }
    }
    for c in connector::ADDED {
        if let Some(p) = c.find() {
            parts.push(format!("{}:{}@{}", c.id, p.display(), mtime_secs(&p)));
        }
    }
    let cc_dir = home_dir().join(".claude/cache/model-catalog");
    if let Ok(entries) = std::fs::read_dir(&cc_dir) {
        let mut latest = 0u64;
        for e in entries.flatten() {
            latest = latest.max(mtime_secs(&e.path()));
        }
        parts.push(format!("cc-catalog:{latest}"));
    }
    // Some AIs are asked only once the person picks them.
    parts.push(format!("picked:{}", crate::harness::chosen_id().unwrap_or_default()));
    parts.push(format!("keys:{}", mtime_secs(&keys::keys_file())));
    parts.push(format!("custom:{}", mtime_secs(&custom_harnesses_file())));
    for a in Agent::ALL {
        if keys::api_key(a).is_some() {
            parts.push(format!("key:{}", a.id()));
        }
    }
    fnv1a64(&parts.join("|"))
}

/// Reads the cached [`DiscoverySnapshot`] without running any subprocess probes.
pub fn load_cached() -> Option<DiscoverySnapshot> {
    let text = std::fs::read_to_string(cache_file()).ok()?;
    let snap: DiscoverySnapshot = serde_json::from_str(&text).ok()?;
    if snap.version != CACHE_VERSION {
        return None;
    }
    Some(snap)
}

fn save_cache(snap: &DiscoverySnapshot) {
    let path = cache_file();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension(format!("writing-{}", std::process::id()));
    // The plan is an account detail. It is for the screen, and not for the file.
    let mut kept = snap.clone();
    for h in &mut kept.harnesses {
        h.plan = None;
        h.auth_methods.clear();
    }
    if let Ok(text) = serde_json::to_string_pretty(&kept) {
        if std::fs::write(&tmp, format!("{text}\n")).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

fn cache_is_fresh(snap: &DiscoverySnapshot, now: u64, fingerprint: &str) -> bool {
    if snap.version != CACHE_VERSION || snap.fingerprint != fingerprint {
        return false;
    }
    let ttl = if snap.degraded { DEGRADED_TTL_SECS } else { CACHE_TTL_SECS };
    now.saturating_sub(snap.fetched_at) < ttl
}

/// Returns the current [`DiscoverySnapshot`], refreshing live via ACP and
/// native probes when the cache is missing, expired, or invalidated.
///
/// Uses an advisory `discovery.lock` so concurrent callers (for example
/// `Waldo.app` and `waldo do`) do not stampede duplicate probe subprocesses.
/// Set `WALDO_NO_PROBE=1` (e.g. in offline tests) to skip subprocess probes.
pub fn discover(force_refresh: bool) -> DiscoverySnapshot {
    let now = state::unix_seconds();
    let fp = compute_fingerprint();
    if !force_refresh {
        if let Some(cached) = load_cached() {
            if cache_is_fresh(&cached, now, &fp) {
                return cached;
            }
        }
    }
    if std::env::var_os("WALDO_NO_PROBE").is_some_and(|v| !v.is_empty() && v != "0") {
        return DiscoverySnapshot {
            version: CACHE_VERSION,
            fetched_at: now,
            fingerprint: fp,
            degraded: false,
            harnesses: Vec::new(),
        };
    }

    let _lock = FileLock::exclusive_timeout(&lock_file(), LOCK_WAIT_TIMEOUT);
    // Another process may have finished probing while we waited on the lock.
    if !force_refresh {
        let now_after = state::unix_seconds();
        if let Some(cached) = load_cached() {
            if cache_is_fresh(&cached, now_after, &fp) {
                return cached;
            }
        }
    }

    let snap = probe_all(force_refresh, state::unix_seconds(), fp);
    save_cache(&snap);
    snap
}

/// Non-blocking stale-while-revalidate lookup for interactive UI paths (such
/// as opening Waldo's box).
///
/// If a cached snapshot exists on disk, returns it immediately (0 ms) and
/// triggers a single-flight background refresh if the cache is stale. Only
/// probes synchronously when no cache exists on disk yet.
pub fn discover_fast() -> DiscoverySnapshot {
    let now = state::unix_seconds();
    let fp = compute_fingerprint();
    if let Some(cached) = load_cached() {
        if !cache_is_fresh(&cached, now, &fp) {
            refresh_in_background();
        }
        return cached;
    }
    discover(false)
}

/// Spawns a single-flight background refresh thread if one is not already
/// running in this process.
pub fn refresh_in_background() {
    if std::env::var_os("WALDO_NO_PROBE").is_some_and(|v| !v.is_empty() && v != "0") {
        return;
    }
    if BG_REFRESHING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        let _ = discover(false);
        BG_REFRESHING.store(false, Ordering::SeqCst);
    });
}

/// Fast non-blocking lookup: returns the cached snapshot if present, or
/// triggers a live probe only when `allow_probe` is true.
pub fn snapshot(allow_probe: bool) -> Option<DiscoverySnapshot> {
    if allow_probe {
        Some(discover(false))
    } else {
        load_cached()
    }
}

/// Looks up one discovered harness by provider ID (`"claude"`, `"gemini"`,
/// `"opencode"`, `"codex"`, or custom ACP harness ID).
pub fn harness_by_id(id: &str, allow_probe: bool) -> Option<DiscoveredHarness> {
    let snap = if allow_probe { discover(true) } else { load_cached()? };
    snap.harnesses.into_iter().find(|h| h.id.eq_ignore_ascii_case(id))
}

/// Every AI in the last look that can run and is not one of the built-in
/// `Agent::ALL` slots: ACP harnesses, and connectors in [`connector::ADDED`].
pub fn extra_runnable_acp_harnesses_in(snap: &DiscoverySnapshot) -> Vec<DiscoveredHarness> {
    snap.harnesses
        .iter()
        .filter(|h| {
            h.runs()
                && h.ready
                && Agent::parse(&h.id).is_none()
                && h.id != "gemini-cli"
        })
        .cloned()
        .collect()
}

/// Returns every runnable dynamically discovered ACP harness that is NOT one
/// of the built-in `Agent::ALL` slots (for example a custom harness from
/// `~/.waldo/harnesses.json` or a standalone `*-acp` binary on `PATH`).
pub fn extra_runnable_acp_harnesses(allow_probe: bool) -> Vec<DiscoveredHarness> {
    let Some(snap) = snapshot(allow_probe) else {
        return Vec::new();
    };
    extra_runnable_acp_harnesses_in(&snap)
}

// ---- Individual harness probes --------------------------------------------

fn probe_acp_harness(
    id: &str,
    brand: &str,
    fallback_name: &str,
    spec: AcpSpec,
    interface: InterfaceKind,
) -> DiscoveredHarness {
    let res = acp::probe(&spec, PROBE_TIMEOUT);
    harness_from_probe(id, brand, fallback_name, spec, interface, res)
}

fn harness_from_probe(
    id: &str,
    brand: &str,
    fallback_name: &str,
    spec: AcpSpec,
    interface: InterfaceKind,
    res: Result<AcpProbeResult, String>,
) -> DiscoveredHarness {
    match res {
        Ok(res) => harness_from_acp_result(id, brand, fallback_name, &spec, interface, res),
        Err(why) => DiscoveredHarness {
            id: id.to_string(),
            brand: brand.to_string(),
            name: fallback_name.to_string(),
            version: None,
            interface,
            discovery_source: "acp".to_string(),
            bin: Some(spec.bin.display().to_string()),
            acp_args: spec.args,
            drop_env: spec.drop_env,
            cwd: Some(spec.cwd.display().to_string()),
            ready: false,
            signed_in: None,
            status_error: Some(why),
            plan: None,
            current_model: None,
            current_thinking: None,
            modes: Vec::new(),
            auth_methods: Vec::new(),
            aliases: BTreeMap::new(),
            models: Vec::new(),
            variant_models: Vec::new(),
        },
    }
}

fn harness_from_acp_result(
    id: &str,
    brand: &str,
    fallback_name: &str,
    spec: &AcpSpec,
    interface: InterfaceKind,
    res: AcpProbeResult,
) -> DiscoveredHarness {
    let display_name = res.title.unwrap_or_else(|| {
        if res.name.is_empty() {
            fallback_name.to_string()
        } else {
            res.name
        }
    });
    let mut aliases = BTreeMap::new();
    // Build convenient aliases from discovered base models (e.g. "neon" -> "gemini-4-neon").
    for m in &res.models {
        let low = m.id.to_ascii_lowercase();
        if id == "gemini" {
            if low == "gemini-4-neon" {
                aliases.insert("neon".into(), m.id.clone());
            } else if low == "gemini-4-carbon" {
                aliases.insert("carbon".into(), m.id.clone());
            } else if low == "gemini-4-hydrogen" {
                aliases.insert("hydrogen".into(), m.id.clone());
            } else if low == "gemini-pro-orchestrator-neon" {
                aliases.insert("orchestrator".into(), m.id.clone());
            }
        }
    }
    DiscoveredHarness {
        id: id.to_string(),
        brand: brand.to_string(),
        name: display_name,
        version: res.version,
        interface,
        discovery_source: "acp".to_string(),
        bin: Some(spec.bin.display().to_string()),
        acp_args: spec.args.clone(),
        drop_env: spec.drop_env.clone(),
        cwd: Some(spec.cwd.display().to_string()),
        ready: res.ready,
        signed_in: None,
        status_error: res.error,
        plan: res.plan,
        current_model: res.current_model,
        current_thinking: res.current_thinking,
        modes: res.modes,
        auth_methods: res.auth_methods,
        aliases,
        models: res.models,
        variant_models: res.variant_models,
    }
}

/// A connector in [`connector::ADDED`]: its login decides.
fn probe_added(c: &'static Connector, bin: PathBuf) -> DiscoveredHarness {
    let login = ask(c, &bin).0;
    DiscoveredHarness {
        id: c.id.to_string(),
        brand: c.brand.to_string(),
        name: c.name.to_string(),
        version: None,
        interface: InterfaceKind::CliStream,
        discovery_source: "cli".to_string(),
        bin: Some(bin.display().to_string()),
        acp_args: Vec::new(),
        drop_env: Vec::new(),
        cwd: None,
        ready: login.known() != Some(false),
        signed_in: login.known(),
        status_error: problem(login),
        plan: Some(c.plan.to_string()),
        current_model: None,
        current_thinking: None,
        modes: Vec::new(),
        auth_methods: Vec::new(),
        aliases: BTreeMap::new(),
        models: Vec::new(),
        variant_models: Vec::new(),
    }
}

fn problem(login: Login) -> Option<String> {
    match login {
        Login::Out(why) => Some(why),
        _ => None,
    }
}

/// Antigravity CLI: its login first, then its models over ACP. Signed out,
/// there is nothing more to ask, and no reason to start its server.
fn probe_agy(bin: PathBuf) -> DiscoveredHarness {
    let login = ask_login(Agent::Gemini, &bin).0;
    let spec = AcpSpec {
        bin,
        args: vec!["acp".into()],
        cwd: default_workdir(),
        drop_env: Agent::Gemini.api_keys().iter().map(|s| (*s).to_string()).collect(),
        probe_model_capabilities: true,
    };
    let known = login.known();
    let res = match login {
        Login::Out(why) => Err(why),
        _ => acp::probe(&spec, PROBE_TIMEOUT),
    };
    // A slow server is no reason to call a signed-in AI not ready. A server
    // that answers and refuses the account is.
    let slow = res.is_err() && known == Some(true);
    // `agy` uses ACP to say what it can do, and runs cleanly via `agy -p`
    // (or `WALDO_ACP=1` for ACP execution).
    let mut h = harness_from_probe("gemini", "Gemini", "Antigravity CLI", spec, InterfaceKind::Acp, res);
    h.signed_in = known;
    if slow {
        h.ready = true;
        h.status_error = None;
    }
    h
}

#[allow(clippy::disallowed_methods)] // probes `claude --version`
fn probe_claude(bin: PathBuf) -> DiscoveredHarness {
    let (login, said) = ask_login(Agent::Claude, &bin);
    // Prefer an installed Claude ACP adapter if present on PATH.
    if let Some(acp_bin) = find_binary("claude-agent-acp").or_else(|| find_binary("claude-code-acp")) {
        let spec = AcpSpec {
            bin: acp_bin,
            args: Vec::new(),
            cwd: default_workdir(),
            drop_env: Agent::Claude.api_keys().iter().map(|s| (*s).to_string()).collect(),
            probe_model_capabilities: true,
        };
        let mut probed = probe_acp_harness("claude", "Claude", "Claude Code", spec, InterfaceKind::Acp);
        probed.signed_in = login.known();
        if probed.ready && login.known() != Some(false) {
            return probed;
        }
    }

    let plan = serde_json::from_str::<Value>(said.trim())
        .ok()
        .and_then(|v| v["planTier"].as_str().or_else(|| v["subscriptionType"].as_str()).map(|t| format!("Claude ({t})")));

    let mut ver_cmd = Command::new(&bin);
    ver_cmd.arg("--version");
    env::sanitize_command(&mut ver_cmd);
    let version = run_command_timeout(&mut ver_cmd, None, Duration::from_secs(4))
        .ok()
        .and_then(|(_, stdout, _)| {
            let s = String::from_utf8_lossy(&stdout);
            s.split_whitespace().next().map(str::to_string)
        });

    let catalog = keys::claude_rich_catalog_from_dir(&keys::claude_catalog_dir());
    let (models, aliases, current_model, current_thinking, source) = match catalog {
        Some(cat) => (
            cat.models,
            cat.aliases,
            cat.current_model,
            cat.current_thinking,
            "claude-catalog".to_string(),
        ),
        None => (
            Vec::new(),
            BTreeMap::new(),
            None,
            None,
            "fallback".to_string(),
        ),
    };

    DiscoveredHarness {
        id: "claude".to_string(),
        brand: "Claude".to_string(),
        name: "Claude Code".to_string(),
        version,
        interface: InterfaceKind::CliStream,
        discovery_source: source,
        bin: Some(bin.display().to_string()),
        acp_args: Vec::new(),
        drop_env: Vec::new(),
        cwd: Some(home_dir().display().to_string()),
        ready: login.known() != Some(false),
        signed_in: login.known(),
        status_error: problem(login),
        plan,
        current_model,
        current_thinking,
        modes: Vec::new(),
        auth_methods: vec!["claude.ai".into()],
        aliases,
        models,
        variant_models: Vec::new(),
    }
}

/// Every model Codex offers on this login, in Codex's own order, and its
/// default. Codex keeps the list, so a new model needs no new Waldo.
fn codex_models(bin: &Path) -> Result<(Vec<DiscoveredModel>, Option<String>), String> {
    let spec = AcpSpec {
        bin: bin.to_path_buf(),
        args: vec!["app-server".into()],
        cwd: default_workdir(),
        drop_env: Agent::Codex.api_keys().iter().map(|s| (*s).to_string()).collect(),
        probe_model_capabilities: false,
    };
    let mut client = acp::AcpClient::connect(&spec, &[])?;
    let who = json!({ "clientInfo": { "name": "waldo", "title": "Waldo", "version": env!("CARGO_PKG_VERSION") } });
    client.request("initialize", who, PROBE_TIMEOUT)?;
    client.notify("initialized")?;
    let mut all = Vec::new();
    let mut cursor = Value::Null;
    // It has a page or two. The limit is for a server that never ends.
    for _ in 0..10 {
        let page = client.request("model/list", json!({ "limit": 100, "cursor": cursor }), PROBE_TIMEOUT)?;
        all.extend(page["data"].as_array().cloned().unwrap_or_default());
        cursor = page["nextCursor"].clone();
        if cursor.is_null() {
            break;
        }
    }
    let _ = client.close_fast();
    Ok(parse_codex_models(&all))
}

/// Codex's `model/list`. Only the thinking levels Waldo has are kept: "ultra"
/// hands work to more agents, and one screen has room for one.
fn parse_codex_models(list: &[Value]) -> (Vec<DiscoveredModel>, Option<String>) {
    let mut default = None;
    let mut models = Vec::new();
    for m in list.iter().filter(|m| m["hidden"] != true) {
        let Some(id) = m["model"].as_str().or_else(|| m["id"].as_str()).filter(|s| !s.is_empty()) else { continue };
        if m["isDefault"] == true {
            default = Some(id.to_string());
        }
        let levels: Vec<String> = m["supportedReasoningEfforts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| e["reasoningEffort"].as_str())
            .filter(|e| matches!(*e, "low" | "medium" | "high" | "xhigh"))
            .map(str::to_string)
            .collect();
        models.push(DiscoveredModel {
            id: id.to_string(),
            label: m["displayName"].as_str().unwrap_or(id).to_string(),
            note: m["description"].as_str().unwrap_or("").to_string(),
            section: "main".into(),
            thinking: if levels.is_empty() {
                ThinkingCapability::None
            } else {
                ThinkingCapability::SeparateEffort { levels, default_level: m["defaultReasoningEffort"].as_str().map(str::to_string) }
            },
            context_window: None,
            supports_images: m["inputModalities"].as_array().map(|a| a.iter().any(|x| x == "image")),
        });
    }
    (models, default)
}

/// `astra` for the newest Astra, and so on. Codex lists the newest first.
fn codex_aliases(models: &[DiscoveredModel]) -> BTreeMap<String, String> {
    let mut aliases = BTreeMap::new();
    for m in models {
        if let Some((_, family)) = m.id.rsplit_once('-').filter(|(_, f)| f.chars().all(|c| c.is_ascii_alphabetic())) {
            aliases.entry(family.to_ascii_lowercase()).or_insert_with(|| m.id.clone());
        }
    }
    aliases
}

fn probe_codex(bin: PathBuf) -> DiscoveredHarness {
    let login = ask_login(Agent::Codex, &bin).0;
    // Signed out, the list is not this person's, so there is nothing to ask.
    let found = if matches!(login, Login::Out(_)) { None } else { codex_models(&bin).ok() };
    let (models, current_model) = found.unwrap_or_default();
    let aliases = codex_aliases(&models);
    if let Some(acp_bin) = find_binary("codex-acp") {
        let spec = AcpSpec {
            bin: acp_bin,
            args: Vec::new(),
            cwd: default_workdir(),
            drop_env: Agent::Codex.api_keys().iter().map(|s| (*s).to_string()).collect(),
            probe_model_capabilities: models.is_empty(),
        };
        let mut probed = probe_acp_harness("codex", "ChatGPT", "Codex", spec, InterfaceKind::Acp);
        if probed.ready && login.known() != Some(false) {
            probed.signed_in = login.known();
            if models.is_empty() {
                probed.aliases = codex_aliases(&probed.models);
            } else {
                (probed.models, probed.current_model, probed.aliases) = (models, current_model, aliases);
            }
            return probed;
        }
    }

    DiscoveredHarness {
        id: "codex".to_string(),
        brand: "ChatGPT".to_string(),
        name: "Codex".to_string(),
        version: None,
        interface: InterfaceKind::CliStream,
        discovery_source: "cli".to_string(),
        bin: Some(bin.display().to_string()),
        acp_args: Vec::new(),
        drop_env: Vec::new(),
        cwd: Some(home_dir().display().to_string()),
        ready: login.known() != Some(false),
        signed_in: login.known(),
        status_error: problem(login),
        plan: Some("ChatGPT".into()),
        current_model,
        current_thinking: None,
        modes: Vec::new(),
        auth_methods: vec!["chatgpt".into()],
        aliases,
        models,
        variant_models: Vec::new(),
    }
}

/// Probes `pi --mode rpc --no-session` via `get_available_models` + `get_state`.
#[allow(clippy::disallowed_methods)] // probes pi RPC server
fn probe_pi(bin: PathBuf) -> DiscoveredHarness {
    let mut cmd = Command::new(&bin);
    cmd.args(["--mode", "rpc", "--no-session"])
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    env::sanitize_command(&mut cmd);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return DiscoveredHarness {
                id: "pi".into(),
                brand: "Pi".into(),
                name: "Pi".into(),
                version: None,
                interface: InterfaceKind::Rpc,
                discovery_source: "pi-rpc".into(),
                bin: Some(bin.display().to_string()),
                acp_args: Vec::new(),
                drop_env: Vec::new(),
                cwd: None,
                ready: false,
                signed_in: None,
                status_error: Some(format!("Could not start pi RPC: {e}")),
                plan: None,
                current_model: None,
                current_thinking: None,
                modes: Vec::new(),
                auth_methods: Vec::new(),
                aliases: BTreeMap::new(),
                models: Vec::new(),
                variant_models: Vec::new(),
            };
        }
    };
    let pgid = child.id() as i32;

    let mut stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let (tx, rx) = mpsc::channel();
    if let Some(out) = stdout {
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
    }
    if let Some(input) = stdin.as_mut() {
        let _ = writeln!(input, "{}", json!({ "id": "1", "type": "get_available_models" }));
        let _ = writeln!(input, "{}", json!({ "id": "2", "type": "get_state" }));
        let _ = input.flush();
    }

    let deadline = Instant::now() + CLI_PROBE_TIMEOUT;
    let mut models_resp: Option<Value> = None;
    let mut state_resp: Option<Value> = None;
    while Instant::now() < deadline && (models_resp.is_none() || state_resp.is_none()) {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(line) => {
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                match v["id"].as_str() {
                    Some("1") => models_resp = Some(v),
                    Some("2") => state_resp = Some(v),
                    _ => {}
                }
            }
            Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(stdin);
    session::terminate_child_group(&mut child, pgid, Duration::from_millis(40), Duration::from_millis(150));

    let mut models = Vec::new();
    if let Some(arr) = models_resp
        .as_ref()
        .and_then(|v| v.pointer("/data/models"))
        .and_then(Value::as_array)
    {
        for m in arr {
            let Some(id) = m["id"].as_str().filter(|s| !s.is_empty()) else { continue };
            let provider = m["provider"].as_str().unwrap_or("");
            let full_id = if provider.is_empty() { id.to_string() } else { format!("{provider}/{id}") };
            let name = m["name"].as_str().unwrap_or(id).to_string();
            let reasoning = m["reasoning"].as_bool().unwrap_or(false);
            let thinking = if let Some(map) = m.get("thinkingLevelMap").and_then(Value::as_object) {
                let levels: Vec<String> = map
                    .iter()
                    .filter(|(_, v)| !v.is_null())
                    .map(|(k, _)| k.clone())
                    .collect();
                if levels.is_empty() {
                    ThinkingCapability::None
                } else {
                    ThinkingCapability::SeparateEffort { levels, default_level: None }
                }
            } else if reasoning {
                ThinkingCapability::SeparateEffort {
                    levels: vec!["off".into(), "low".into(), "medium".into(), "high".into()],
                    default_level: None,
                }
            } else {
                ThinkingCapability::None
            };
            let supports_images = m["input"]
                .as_array()
                .map(|a| a.iter().any(|x| x.as_str() == Some("image")));
            models.push(DiscoveredModel {
                id: full_id,
                label: name,
                note: if provider.is_empty() { "Pi RPC".into() } else { format!("{provider} via Pi") },
                section: "main".into(),
                thinking,
                context_window: m["contextWindow"].as_u64(),
                supports_images,
            });
        }
    }

    let current_model = state_resp
        .as_ref()
        .and_then(|v| v.pointer("/data/model/id"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let current_thinking = state_resp
        .as_ref()
        .and_then(|v| v.pointer("/data/thinkingLevel"))
        .and_then(Value::as_str)
        .map(str::to_string);

    DiscoveredHarness {
        id: "pi".into(),
        brand: "Pi".into(),
        name: "Pi".into(),
        version: None,
        interface: InterfaceKind::Rpc,
        discovery_source: "pi-rpc".into(),
        bin: Some(bin.display().to_string()),
        acp_args: Vec::new(),
        drop_env: Vec::new(),
        cwd: None,
        ready: !models.is_empty(),
        signed_in: None,
        status_error: if models.is_empty() {
            Some("Pi RPC returned no models.".into())
        } else {
            None
        },
        plan: None,
        current_model,
        current_thinking,
        modes: Vec::new(),
        auth_methods: Vec::new(),
        aliases: BTreeMap::new(),
        models,
        variant_models: Vec::new(),
    }
}

/// Probes `GET /v1/models` (or Gemini `GET /v1beta/models`) for a direct API
/// provider whose key is configured.
#[allow(clippy::disallowed_methods)] // calls system curl with config over stdin
pub fn probe_direct_http_models(agent: Agent, api_key: &str) -> Result<Vec<DiscoveredModel>, String> {
    let (url, headers): (&str, Vec<(&str, String)>) = match agent {
        Agent::Claude => (
            "https://api.anthropic.com/v1/models",
            vec![
                ("x-api-key", api_key.to_string()),
                ("anthropic-version", "2023-06-01".to_string()),
            ],
        ),
        Agent::Gemini => (
            "https://generativelanguage.googleapis.com/v1beta/models",
            vec![("x-goog-api-key", api_key.to_string())],
        ),
        Agent::Codex => (
            "https://api.openai.com/v1/models",
            vec![("Authorization", format!("Bearer {api_key}"))],
        ),
        Agent::Grok => (
            "https://api.x.ai/v1/models",
            vec![("Authorization", format!("Bearer {api_key}"))],
        ),
        Agent::Groq => (
            "https://api.groq.com/openai/v1/models",
            vec![("Authorization", format!("Bearer {api_key}"))],
        ),
        Agent::OpenRouter => (
            "https://openrouter.ai/api/v1/models",
            vec![("Authorization", format!("Bearer {api_key}"))],
        ),
        Agent::OpenCode => return Ok(Vec::new()),
    };

    let mut cfg = format!("url = \"{}\"\n", url);
    for (k, v) in headers {
        let escaped = v.replace('\\', "\\\\").replace('"', "\\\"");
        cfg.push_str(&format!("header = \"{k}: {escaped}\"\n"));
    }

    let curl = if Path::new("/usr/bin/curl").exists() { "/usr/bin/curl" } else { "curl" };
    let mut cmd = Command::new(curl);
    cmd.args(["-sS", "--max-time", "5", "-K", "-"]);
    env::sanitize_command(&mut cmd);
    let (status, stdout, stderr) = run_command_timeout(&mut cmd, Some(cfg.as_bytes()), HTTP_PROBE_TIMEOUT)
        .map_err(|e| format!("Could not run curl: {e}"))?;
    if !status.success() {
        return Err(String::from_utf8_lossy(&stderr).trim().to_string());
    }
    let body: Value = serde_json::from_slice(&stdout).map_err(|e| e.to_string())?;
    Ok(parse_http_models(agent, &body))
}

/// Parses OpenAI/Anthropic `/v1/models` and Gemini `/v1beta/models` payloads.
pub fn parse_http_models(agent: Agent, body: &Value) -> Vec<DiscoveredModel> {
    let mut out = Vec::new();
    if agent == Agent::Gemini {
        if let Some(arr) = body.get("models").and_then(Value::as_array) {
            for m in arr {
                let methods = m.get("supportedGenerationMethods").and_then(Value::as_array);
                let can_gen = methods
                    .map(|arr| arr.iter().any(|x| x.as_str() == Some("generateContent")))
                    .unwrap_or(true);
                if !can_gen {
                    continue;
                }
                let raw_name = m["name"].as_str().unwrap_or("");
                let id = raw_name.strip_prefix("models/").unwrap_or(raw_name).trim();
                if id.is_empty() {
                    continue;
                }
                let label = m["displayName"].as_str().unwrap_or(id).to_string();
                let desc = m["description"].as_str().unwrap_or("Gemini API");
                out.push(DiscoveredModel {
                    id: id.to_string(),
                    label,
                    note: crate::harness::cut(desc, 64),
                    section: "main".into(),
                    thinking: ThinkingCapability::SeparateEffort {
                        levels: vec!["off".into(), "low".into(), "medium".into(), "high".into()],
                        default_level: Some("low".into()),
                    },
                    context_window: m["inputTokenLimit"].as_u64(),
                    supports_images: Some(true),
                });
            }
        }
        return out;
    }

    if let Some(arr) = body.get("data").and_then(Value::as_array) {
        for m in arr {
            let Some(id) = m["id"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            let label = m["display_name"]
                .as_str()
                .or_else(|| m["name"].as_str())
                .unwrap_or(id)
                .to_string();
            out.push(DiscoveredModel {
                id: id.to_string(),
                label,
                note: format!("{} API", agent.brand()),
                section: "main".into(),
                thinking: ThinkingCapability::SeparateEffort {
                    levels: vec!["off".into(), "low".into(), "medium".into(), "high".into()],
                    default_level: None,
                },
                context_window: m["context_length"].as_u64(),
                supports_images: None,
            });
        }
    }
    out
}

/// `all` is for a person who asked with `waldo discover --refresh`. Without it,
/// only Claude Code, Antigravity, the AI they picked, and those they listed are
/// started: another company's program may use the network and write files.
fn probe_all(all: bool, now: u64, fingerprint: String) -> DiscoverySnapshot {
    let picked = crate::harness::chosen_id();
    let wanted = |id: &str| all || picked.as_deref() == Some(id);
    let mut jobs: Vec<Box<dyn FnOnce() -> DiscoveredHarness + Send>> = Vec::new();
    let mut seen_acp_bins: HashSet<String> = HashSet::from([
        "claude-agent-acp".to_string(),
        "claude-code-acp".to_string(),
        "codex-acp".to_string(),
    ]);

    // 1. Antigravity CLI (`agy login --status`, then `agy acp`)
    if let Some(bin) = Agent::Gemini.find() {
        jobs.push(Box::new(move || probe_agy(bin)));
    }

    // 2. Claude Code (prefers `claude-agent-acp` if installed, else live catalog + `claude auth status`)
    if let Some(bin) = Agent::Claude.find() {
        jobs.push(Box::new(move || probe_claude(bin)));
    }

    // 3. OpenCode (`opencode acp --cwd <dir>`): full native ACP discovery and execution
    if let Some(bin) = Agent::OpenCode.find().filter(|_| wanted("opencode")) {
        let cwd = default_workdir();
        jobs.push(Box::new(move || {
            let cwd_arg = cwd.display().to_string();
            probe_acp_harness(
                "opencode",
                "OpenCode",
                "OpenCode",
                AcpSpec {
                    bin,
                    args: vec!["acp".into(), "--cwd".into(), cwd_arg],
                    cwd,
                    drop_env: Vec::new(),
                    probe_model_capabilities: false,
                },
                InterfaceKind::Acp,
            )
        }));
    }

    // 4. Codex (`codex login status`, `model/list`, and `codex-acp` if installed)
    if let Some(bin) = Agent::Codex.find().filter(|_| wanted("codex")) {
        jobs.push(Box::new(move || probe_codex(bin)));
    }

    // 5. Standalone Gemini CLI (`gemini --acp`): probed via ACP so status is honest
    if let Some(bin) = find_binary("gemini").filter(|_| all) {
        let cwd = default_workdir();
        jobs.push(Box::new(move || {
            probe_acp_harness(
                "gemini-cli",
                "Gemini CLI",
                "Gemini CLI",
                AcpSpec {
                    bin,
                    args: vec!["--acp".into()],
                    cwd,
                    drop_env: Agent::Gemini.api_keys().iter().map(|s| (*s).to_string()).collect(),
                    probe_model_capabilities: false,
                },
                InterfaceKind::Acp,
            )
        }));
    }

    // 6. Pi (`pi --mode rpc`): structured RPC discovery
    if let Some(bin) = find_binary("pi").filter(|_| all) {
        jobs.push(Box::new(move || probe_pi(bin)));
    }

    // 7. Connectors with a file of their own and no slot in `Agent`
    for c in connector::ADDED.iter().copied() {
        if let Some(bin) = c.find() {
            jobs.push(Box::new(move || probe_added(c, bin)));
        }
    }

    // 8. Custom user-registered ACP harnesses in `~/.waldo/harnesses.json`
    let customs = load_custom_harnesses().unwrap_or_else(|why| {
        jobs.push(Box::new(move || not_listed("harnesses.json", "harnesses.json", why)));
        Vec::new()
    });
    let custom_ids: Vec<String> = customs.iter().map(|c| c.id.clone()).collect();
    for custom in customs {
        let Some(bin) = find_binary(&custom.bin) else {
            let why = format!("There is no command {} on this computer.", custom.bin);
            jobs.push(Box::new(move || not_listed(&custom.id, custom.brand.as_deref().unwrap_or(&custom.id), why)));
            continue;
        };
        seen_acp_bins.insert(bin.file_name().unwrap_or_default().to_string_lossy().to_string());
        let id = custom.id.clone();
        let brand = custom.brand.clone().unwrap_or_else(|| custom.id.clone());
        let name = brand.clone();
        let args = custom.args.clone();
        let cwd = custom.cwd.as_deref().map(PathBuf::from).unwrap_or_else(default_workdir);
        jobs.push(Box::new(move || {
            probe_listed(&id, &brand, &name, AcpSpec { bin, args, cwd, drop_env: custom.drop_env, probe_model_capabilities: true })
        }));
    }

    // 9. Any standalone `*-acp` binaries on PATH
    for (bin_name, bin_path) in find_extra_acp_binaries(&seen_acp_bins) {
        // `grok-acp` keeps its whole name: Waldo has a Grok already.
        let id = Some(bin_name.strip_suffix("-acp").unwrap_or(&bin_name)).filter(|s| Agent::parse(s).is_none()).unwrap_or(&bin_name).to_string();
        if !wanted(&id) {
            continue;
        }
        let brand = id.clone();
        let cwd = default_workdir();
        jobs.push(Box::new(move || {
            probe_listed(&id, &brand, &bin_name, AcpSpec { bin: bin_path, args: Vec::new(), cwd, drop_env: Vec::new(), probe_model_capabilities: true })
        }));
    }

    // 10. Configured direct HTTP API keys (`GET /v1/models` / `GET /v1beta/models`)
    for agent in Agent::ALL {
        // A key from the environment is not sent anywhere before a yes.
        if let Some(api_key) = keys::stored_key(agent) {
            jobs.push(Box::new(move || {
                let id = format!("{}-api", agent.id());
                let models = probe_direct_http_models(agent, &api_key);
                match models {
                    Ok(list) => DiscoveredHarness {
                        id,
                        brand: agent.brand().to_string(),
                        name: agent.active_name().to_string(),
                        version: None,
                        interface: InterfaceKind::DirectHttp,
                        discovery_source: "http-models".to_string(),
                        bin: None,
                        acp_args: Vec::new(),
                        drop_env: Vec::new(),
                        cwd: None,
                        ready: !list.is_empty(),
                        signed_in: None,
                        status_error: None,
                        plan: Some("API key".into()),
                        current_model: None,
                        current_thinking: None,
                        modes: Vec::new(),
                        auth_methods: vec!["api-key".into()],
                        aliases: BTreeMap::new(),
                        models: list,
                        variant_models: Vec::new(),
                    },
                    Err(e) => DiscoveredHarness {
                        id,
                        brand: agent.brand().to_string(),
                        name: agent.active_name().to_string(),
                        version: None,
                        interface: InterfaceKind::DirectHttp,
                        discovery_source: "http-models".to_string(),
                        bin: None,
                        acp_args: Vec::new(),
                        drop_env: Vec::new(),
                        cwd: None,
                        ready: false,
                        signed_in: None,
                        status_error: Some(e),
                        plan: Some("API key".into()),
                        current_model: None,
                        current_thinking: None,
                        modes: Vec::new(),
                        auth_methods: vec!["api-key".into()],
                        aliases: BTreeMap::new(),
                        models: Vec::new(),
                        variant_models: Vec::new(),
                    },
                }
            }));
        }
    }

    // Run all probes in parallel so cold-cache discovery completes in ~1.7s total.
    let harnesses: Vec<DiscoveredHarness> = std::thread::scope(|s| {
        let handles: Vec<_> = jobs.into_iter().map(|job| s.spawn(job)).collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    });

    // Mark degraded if a primary installed ACP harness (like `agy` or `opencode`)
    // failed to emit models, so we retry soon instead of pinning an empty list.
    let degraded = harnesses.iter().any(|h| {
        if connector::added(&h.id).is_some() || custom_ids.contains(&h.id) {
            return !h.ready;
        }
        matches!(h.id.as_str(), "gemini" | "opencode" | "claude" | "codex")
            && (!h.ready || (matches!(h.id.as_str(), "gemini" | "codex") && h.models.is_empty()))
    });

    DiscoverySnapshot {
        version: CACHE_VERSION,
        fetched_at: now,
        fingerprint,
        degraded,
        harnesses,
    }
}

/// Converts a discovered harness into the same JSON shape consumed by
/// `Waldo.app` (`status --json`) and `overlay.html`.
pub fn custom_harness_status_json(h: &DiscoveredHarness) -> Value {
    let saved_model = keys::chosen_model_for_id(&h.id);
    let model = saved_model
        .or_else(|| h.current_model.clone())
        .or_else(|| h.picker_models().first().map(|m| m.id.clone()))
        .unwrap_or_default();
    let thinking = keys::chosen_thinking_for_id(&h.id, Thinking::Off);
    let cap = h.thinking_for_model(&model).unwrap_or(ThinkingCapability::None);
    let thinking_levels = cap.ui_levels();
    let model_label = h
        .find_model(&model)
        .map(|m| m.label.clone())
        .unwrap_or_else(|| model.clone());
    let models: Vec<Value> = h
        .picker_models()
        .into_iter()
        .map(|m| {
            json!({
                "id": m.id,
                "label": m.label,
                "note": m.note,
                "thinking_levels": m.thinking.ui_levels(),
            })
        })
        .collect();
    json!({
        "id": h.id,
        "brand": h.brand,
        "name": h.name,
        "plan": h.plan.clone().unwrap_or_else(|| format!("{} · {}", h.brand, model_label)),
        "path": if h.ready { h.bin.clone() } else { None },
        "url": "",
        "key_url": "",
        "has_key": false,
        "has_cli": h.bin.is_some(),
        "interface": h.interface.as_str(),
        "discovery_source": h.discovery_source,
        "version": h.version,
        "ready_error": h.status_error,
        "model": model,
        "model_label": model_label,
        "thinking": thinking.id(),
        "thinking_label": thinking.label(),
        "thinking_levels": thinking_levels,
        "models": models,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connector::{agy::login as agy_login, claude::login as claude_login};

    #[test]
    fn parses_openai_and_gemini_http_model_responses() {
        let openai = json!({
            "data": [
                { "id": "gpt-4.1", "object": "model" },
                { "id": "o3", "object": "model" }
            ]
        });
        let parsed = parse_http_models(Agent::Codex, &openai);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].id, "gpt-4.1");

        let gemini = json!({
            "models": [
                {
                    "name": "models/gemini-4-neon",
                    "displayName": "Gemini 4 Neon",
                    "description": "Flagship model",
                    "inputTokenLimit": 1048576,
                    "supportedGenerationMethods": ["generateContent"]
                },
                {
                    "name": "models/text-embedding-004",
                    "displayName": "Embedding",
                    "supportedGenerationMethods": ["embedContent"]
                }
            ]
        });
        let g = parse_http_models(Agent::Gemini, &gemini);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].id, "gemini-4-neon");
        assert_eq!(g[0].context_window, Some(1048576));
    }

    /// Lines as Claude Code 2.1.356 and Antigravity CLI 1.6.4 printed them.
    #[test]
    fn each_ai_says_whether_it_is_signed_in() {
        assert_eq!(claude_login(r#"{"loggedIn": true, "authMethod": "claude.ai"}"#), Login::In);
        let out = claude_login("{\n  \"loggedIn\": false,\n  \"authMethod\": \"none\"\n}");
        assert!(matches!(&out, Login::Out(why) if why.contains("signed out") && why.contains("claude auth login")));
        assert_eq!(claude_login("error: unknown command 'auth'"), Login::Unsure);
        assert_eq!(claude_login(""), Login::Unsure);

        assert_eq!(agy_login("Signed in as me@example.com (Google OAuth)."), Login::In);
        let out = agy_login("Error: not signed in; run 'agy login' to sign in");
        assert!(matches!(&out, Login::Out(why) if why.contains("agy login")));
        assert_eq!(agy_login("flag provided but not defined: -status"), Login::Unsure);
    }

    /// Lines as Codex 0.180.0 printed them, cut short.
    #[test]
    fn codex_says_which_models_it_has() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("waldo-codex-models-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("codex");
        let script = r#"#!/bin/sh
[ -n "$OPENAI_API_KEY" ] && exit 9
[ "$1" = login ] && { [ -e "$0.out" ] && echo "Not logged in" || echo "Logged in using ChatGPT"; exit 0; }
[ "$1" = app-server ] || exit 1
touch "$0.served"
read -r l; echo '{"id":1,"result":{"userAgent":"waldo"}}'; echo '{"method":"remoteControl/status/changed","params":{}}'
read -r l; read -r l
echo '{"id":2,"result":{"data":[{"id":"gpt-6.3-astra","model":"gpt-6.3-astra","displayName":"GPT-6.3-Astra","description":"Our most capable and intuitive model.","hidden":false,"supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"xhigh"},{"reasoningEffort":"max"},{"reasoningEffort":"ultra"},{"reasoningEffort":"persistent"}],"defaultReasoningEffort":"low","inputModalities":["text","image","audio"],"isDefault":true}],"nextCursor":"p2"}}'
read -r l; case "$l" in *p2*) ;; *) exit 1;; esac
echo '{"id":3,"result":{"data":[{"id":"gpt-6.2-astra","model":"gpt-6.2-astra","displayName":"GPT-6.2-Astra","supportedReasoningEfforts":[]},{"id":"old","model":"old","hidden":true}],"nextCursor":null}}'
read -r l
"#;
        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();

        let h = probe_codex(bin.clone());
        assert!(h.ready && h.signed_in == Some(true));
        assert_eq!(h.models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["gpt-6.3-astra", "gpt-6.2-astra"]);
        assert_eq!(h.current_model.as_deref(), Some("gpt-6.3-astra"));
        assert_eq!(h.models[0].thinking.ui_levels(), ["low", "xhigh"]);
        assert_eq!(h.aliases["astra"], "gpt-6.3-astra", "the newest one");

        std::fs::remove_file(dir.join("codex.served")).unwrap();
        std::fs::write(dir.join("codex.out"), "").unwrap();
        let h = probe_codex(bin);
        assert!(!h.ready && h.models.is_empty());
        assert!(!dir.join("codex.served").exists(), "signed out, its server is not started");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_signed_out_ai_is_installed_and_not_ready() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("waldo-signed-out-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fake = |name: &str, script: &str| {
            let bin = dir.join(name);
            std::fs::write(&bin, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            bin
        };
        let agy = fake("agy", "[ \"$1\" = login ] && { echo \"Error: not signed in; run 'agy login' to sign in\" >&2; exit 1; }; touch \"$0.served\"");
        let h = probe_agy(agy.clone());
        assert!(!h.ready && h.signed_in == Some(false) && h.status_error.unwrap().contains("signed out"));
        assert!(!agy.with_extension("served").exists(), "its server is not started");

        let claude = fake("claude", "[ -n \"$ANTHROPIC_API_KEY\" ] && exit 9; echo '{\"loggedIn\":true}'");
        assert_eq!(ask_login(Agent::Claude, &claude).0, Login::In);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn it_looks_where_installers_put_things() {
        let home = std::env::temp_dir().join(format!("waldo-installs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        for v in ["v9.0.0", "v24.1.0", "v22.3.0"] {
            std::fs::create_dir_all(home.join(".nvm/versions/node").join(v).join("bin")).unwrap();
        }
        let dirs = install_dirs(&home);
        for want in [home.join(".local/bin"), "/opt/homebrew/bin".into(), "/usr/local/bin".into(), home.join(".volta/bin")] {
            assert!(dirs.contains(&want), "{}", want.display());
        }
        let nvm: Vec<&PathBuf> = dirs.iter().filter(|d| d.starts_with(home.join(".nvm"))).collect();
        assert_eq!(nvm.len(), 3);
        assert!(nvm[0].ends_with("v24.1.0/bin") && nvm[2].ends_with("v9.0.0/bin"), "the newest Node first");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// The way to add an AI with no code, from the file to the answer.
    #[test]
    fn an_ai_listed_in_a_file_runs_a_task() {
        use crate::acp::{run_prompt, AcpRun};
        use crate::harness::{resolve_target, tool_line, Backend, Ev, Server};
        use std::os::unix::fs::PermissionsExt;
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("waldo-listed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("path")).unwrap();
        // It lists no models, and writes down the key it sees.
        let script = r#"#!/bin/sh
echo "${MINE_API_KEY:-none}" > "$0.key"
while IFS= read -r line; do
    id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
    case "$line" in
        *'"method":"initialize"'*) echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"agentInfo\":{\"name\":\"mine\"},\"agentCapabilities\":{}}}" ;;
        *'"method":"session/new"'*) echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"sessionId\":\"s-1\"}}" ;;
        *'"method":"session/prompt"'*)
            echo '{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"tool_call","toolCallId":"t-1","status":"in_progress","title":"waldo_see","rawInput":{"app":"Notes"}}}}'
            echo '{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Notes is open."}}}}'
            echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}}" ;;
    esac
done
"#;
        let fake = |name: &str| {
            let bin = root.join("path").join(name);
            std::fs::write(&bin, script).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            bin
        };
        let bin = fake("my-agent");
        fake("other-acp");
        fake("grok-acp");
        let path = format!("{}:/usr/bin:/bin", root.join("path").display());
        let set = [("WALDO_HOME", root.as_os_str()), ("HOME", root.as_os_str()), ("PATH", path.as_ref()), ("MINE_API_KEY", "not-a-key".as_ref())];
        let was: Vec<_> = set.iter().map(|(k, _)| (*k, std::env::var_os(k))).collect();
        for (k, v) in set {
            std::env::set_var(k, v);
        }
        let list = |text: &str| std::fs::write(custom_harnesses_file(), text).unwrap();
        let why = |id: &str| harness_by_id(id, false).and_then(|h| h.status_error).unwrap_or_default();

        list(r#"[{ "id": "mine", "brand": "Mine", "bin": "my-agent", "args": ["acp"], "drop_env": ["MINE_API_KEY"] }]"#);
        let look = discover(true);
        let shown = extra_runnable_acp_harnesses_in(&look);
        assert!(shown.iter().any(|h| h.id == "mine" && h.brand == "Mine" && h.acp_args == ["acp"]));
        assert!(shown.iter().any(|h| h.id == "other"), "a name that ends in -acp needs no file");
        assert!(shown.iter().any(|h| h.id == "grok-acp"), "and it does not hide behind an AI Waldo has");

        let (target, backend) = resolve_target(Some("mine"), None, None).unwrap();
        let Backend::Acp { spec, model, .. } = backend else { panic!("{backend:?}") };
        assert_eq!((target.id(), &spec.bin, &model), ("mine", &bin, &None));
        let server = Server { waldo: Path::new("/bin/waldo"), env: &[] };
        let run = AcpRun { spec: &spec, task: "open Notes", instructions: "", resume: None, model: None, thinking: None, server: &server };
        let mut events = Vec::new();
        run_prompt(&run, |_| {}, |ev| events.push(ev)).unwrap();
        assert!(events.contains(&Ev::Tool(tool_line("mcp__waldo__see", &json!({ "app": "Notes" })))), "{events:?}");
        assert!(matches!(events.last(), Some(Ev::Done { ok: true, answer, .. }) if answer == "Notes is open."));
        let key = std::fs::read_to_string(root.join("path/my-agent.key")).unwrap();
        assert_eq!(key.trim(), "none", "the key it was told to drop is gone");

        // A mistake in the file is said, not passed over.
        list(r#"[{ "id": "mine", "bin": "not-here" }]"#);
        discover(true);
        assert!(why("mine").contains("no command not-here"), "{}", why("mine"));
        assert!(resolve_target(Some("mine"), None, None).is_err());
        list(r#"[{ "id": "mine", "bin": "my-agent", }]"#);
        assert!(load_custom_harnesses().unwrap_err().contains("cannot read it"));
        list(r#"[{ "id": "claude", "bin": "my-agent" }]"#);
        assert!(load_custom_harnesses().unwrap_err().contains("another id"));

        for (k, v) in was {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cache_freshness_respects_degraded_ttl_and_fingerprint() {
        let snap = DiscoverySnapshot {
            version: CACHE_VERSION,
            fetched_at: 1000,
            fingerprint: "abc".into(),
            degraded: false,
            harnesses: Vec::new(),
        };
        assert!(cache_is_fresh(&snap, 1200, "abc"));
        assert!(!cache_is_fresh(&snap, 1400, "abc"));
        assert!(!cache_is_fresh(&snap, 1005, "different"));

        let degraded = DiscoverySnapshot { degraded: true, ..snap };
        assert!(cache_is_fresh(&degraded, 1010, "abc"));
        assert!(!cache_is_fresh(&degraded, 1020, "abc"));
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // spawns /bin/sh to verify timeout & process-group cleanup
    fn command_timeout_kills_stalled_probe_and_its_grandchildren() {
        let dir = std::env::temp_dir().join(format!("waldo-disc-timeout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pid_file = dir.join("child.pid");
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c").arg(format!("(trap '' TERM; sleep 60) & echo $! > \"{}\"; sleep 60", pid_file.display()));

        let t0 = Instant::now();
        let res = run_command_timeout(&mut cmd, None, Duration::from_millis(250));
        let elapsed = t0.elapsed();

        assert!(res.is_err(), "stalled command must time out");
        assert!(elapsed < Duration::from_secs(2), "timeout cleanup must be fast (took {elapsed:?})");
        if let Ok(raw) = std::fs::read_to_string(&pid_file) {
            if let Ok(gpid) = raw.trim().parse::<i32>() {
                assert!(!session::alive(gpid), "grandchild {gpid} must be terminated on timeout");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
