//! Child-process environment hygiene for Waldo.
//!
//! When `Waldo.app` or `waldo` is launched from an IDE or sandboxed agent shell,
//! macOS `open` and child process spawning can inherit ephemeral loopback proxy
//! variables (`HTTP_PROXY=http://127.0.0.1:<port>`) and temporary MITM CA cert
//! paths (`SSL_CERT_FILE`, `NODE_EXTRA_CA_CERTS`, `CURL_CA_BUNDLE`, ...). Once
//! that parent session closes, the loopback port stops listening and every
//! downstream CLI (`claude`, `agy`, `opencode`, `codex`) or `curl` call hangs
//! or fails with `ECONNREFUSED` or a broken model catalog.
//!
//! This module checks loopback proxies with a short TCP probe at spawn time:
//! live user proxies (corporate proxies or a running local proxy such as Clash
//! or Charles) are preserved untouched, while dead loopback proxies and missing
//! or ephemeral proxy CA bundle paths are stripped automatically.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Proxy environment variables checked before spawning network-facing children.
pub const PROXY_VARS: &[&str] = &[
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "http_proxy",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
];

/// Custom CA bundle environment variables that break TLS if stale or paired
/// with a dead ephemeral MITM proxy.
pub const CA_VARS: &[&str] = &[
    "SSL_CERT_FILE",
    "NODE_EXTRA_CA_CERTS",
    "CURL_CA_BUNDLE",
    "REQUESTS_CA_BUNDLE",
    "AWS_CA_BUNDLE",
    "GIT_SSL_CAINFO",
    "GRPC_DEFAULT_SSL_ROOTS_FILE_PATH",
    "PIP_CERT",
    "npm_config_cafile",
];

const PROBE_TIMEOUT: Duration = Duration::from_millis(60);

/// Parses a loopback `SocketAddr` from a proxy URL such as
/// `http://127.0.0.1:51899`, `http://localhost:8080/`, `socks5://[::1]:1080`,
/// or `127.0.0.1:7890`. Returns `None` for non-loopback proxies or unparseable
/// values so remote corporate proxies are never touched.
pub fn parse_loopback_proxy(raw: &str) -> Option<SocketAddr> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let after_scheme = match trimmed.find("://") {
        Some(idx) => &trimmed[idx + 3..],
        None => trimmed,
    };
    let authority = after_scheme.split('/').next().unwrap_or("");
    // Strip optional `user:pass@`.
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    if host_port.is_empty() {
        return None;
    }
    let (host, port_str) = if let Some(rest) = host_port.strip_prefix('[') {
        let close = rest.find(']')?;
        let h = &rest[..close];
        let after = rest[close + 1..].strip_prefix(':')?;
        (h, after)
    } else {
        let (h, p) = host_port.rsplit_once(':')?;
        (h, p)
    };
    let port: u16 = port_str.parse().ok()?;
    let ip = match host.to_ascii_lowercase().as_str() {
        "localhost" | "127.0.0.1" => IpAddr::V4(Ipv4Addr::LOCALHOST),
        "::1" => IpAddr::V6(Ipv6Addr::LOCALHOST),
        other => {
            let parsed: IpAddr = other.parse().ok()?;
            if !parsed.is_loopback() {
                return None;
            }
            parsed
        }
    };
    Some(SocketAddr::new(ip, port))
}

/// True if a CA bundle path looks like an ephemeral sandbox proxy certificate.
pub fn looks_ephemeral_ca(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let is_temp = lower.starts_with("/var/folders/")
        || lower.starts_with("/private/var/folders/")
        || lower.starts_with("/tmp/")
        || lower.starts_with("/private/tmp/");
    is_temp && (lower.contains("proxy_cert") || lower.contains("proxy-cert") || lower.contains("mitm"))
}

fn tcp_listening(addr: SocketAddr) -> bool {
    TcpStream::connect_timeout(&addr, PROBE_TIMEOUT).is_ok()
}

/// Summary of environment variables that should be removed before spawning a
/// network-facing child process.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SanitizePlan {
    pub remove: Vec<String>,
    pub dead_proxies: Vec<(String, String)>,
    pub stale_ca: Vec<(String, String)>,
}

/// Computes which proxy and CA variables are dead or stale using injectable
/// lookup and probe functions (for deterministic unit testing).
pub fn plan_sanitize(
    get_var: impl Fn(&str) -> Option<String>,
    is_listening: impl Fn(SocketAddr) -> bool,
    file_exists: impl Fn(&Path) -> bool,
) -> SanitizePlan {
    let mut plan = SanitizePlan::default();
    let mut cache: HashMap<SocketAddr, bool> = HashMap::new();

    for &var in PROXY_VARS {
        let Some(val) = get_var(var) else { continue };
        let Some(addr) = parse_loopback_proxy(&val) else { continue };
        let alive = *cache.entry(addr).or_insert_with(|| is_listening(addr));
        if !alive {
            plan.dead_proxies.push((var.to_string(), val));
            plan.remove.push(var.to_string());
        }
    }

    let had_dead_proxy = !plan.dead_proxies.is_empty();
    for &var in CA_VARS {
        let Some(val) = get_var(var) else { continue };
        let trimmed = val.trim();
        if trimmed.is_empty() {
            continue;
        }
        let missing = !file_exists(Path::new(trimmed));
        let ephemeral_with_dead_proxy = had_dead_proxy && looks_ephemeral_ca(trimmed);
        if missing || ephemeral_with_dead_proxy {
            plan.stale_ca.push((var.to_string(), val));
            plan.remove.push(var.to_string());
        }
    }

    plan
}

/// Computes the sanitization plan for the current process environment.
pub fn current_sanitize_plan() -> SanitizePlan {
    plan_sanitize(
        |k| std::env::var(k).ok(),
        tcp_listening,
        |p| p.is_file(),
    )
}

/// Removes dead loopback proxy variables and missing/ephemeral CA cert paths
/// from `cmd` so child CLIs, ACP servers, and `curl` calls never inherit a
/// broken sandbox network environment.
pub fn sanitize_command(cmd: &mut Command) -> SanitizePlan {
    let plan = current_sanitize_plan();
    for var in &plan.remove {
        cmd.env_remove(var);
    }
    if let Some(path) = path_with_program(Path::new(cmd.get_program()), std::env::var_os("PATH").as_deref()) {
        cmd.env("PATH", path);
    }
    plan
}

/// PATH with the program's own folder in front, or None when it is there
/// already. An AI installed with npm is a script that needs the `node` beside
/// it, and an app opened from Finder may not have that folder on its PATH.
fn path_with_program(program: &Path, path: Option<&OsStr>) -> Option<OsString> {
    let dir = program.parent().filter(|d| d.is_absolute())?;
    let had: Vec<PathBuf> = path.map(|p| std::env::split_paths(p).collect()).unwrap_or_default();
    if had.iter().any(|d| d == dir) {
        return None;
    }
    std::env::join_paths(std::iter::once(dir.to_path_buf()).chain(had)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn parses_loopback_proxies_and_ignores_remote_hosts() {
        assert_eq!(
            parse_loopback_proxy("http://127.0.0.1:51899"),
            Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 51899))
        );
        assert_eq!(
            parse_loopback_proxy("https://localhost:8080/"),
            Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8080))
        );
        assert_eq!(
            parse_loopback_proxy("socks5://user:pass@[::1]:1080"),
            Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 1080))
        );
        assert_eq!(parse_loopback_proxy("http://proxy.corp.internal:3128"), None);
        assert_eq!(parse_loopback_proxy("http://10.0.0.5:8080"), None);
        assert_eq!(parse_loopback_proxy(""), None);
    }

    #[test]
    fn strips_dead_loopback_proxy_and_ephemeral_ca_but_preserves_live_proxies() {
        let env_map: HashMap<&str, &str> = [
            ("HTTP_PROXY", "http://127.0.0.1:59999"),
            ("https_proxy", "http://127.0.0.1:59999"),
            ("ALL_PROXY", "http://127.0.0.1:7890"),
            ("SSL_CERT_FILE", "/var/folders/_f/abc/T/proxy_cert_12345.pem"),
            ("CURL_CA_BUNDLE", "/nonexistent/ca.pem"),
            ("NODE_EXTRA_CA_CERTS", "/etc/ssl/corp-root.pem"),
        ]
        .into_iter()
        .collect();

        let plan = plan_sanitize(
            |k| env_map.get(k).map(|s| (*s).to_string()),
            |addr| addr.port() == 7890,
            |p| p != Path::new("/nonexistent/ca.pem"),
        );

        assert!(plan.remove.contains(&"HTTP_PROXY".to_string()));
        assert!(plan.remove.contains(&"https_proxy".to_string()));
        assert!(!plan.remove.contains(&"ALL_PROXY".to_string()), "live local proxy must stay");
        assert!(plan.remove.contains(&"SSL_CERT_FILE".to_string()), "ephemeral proxy cert dropped with dead proxy");
        assert!(plan.remove.contains(&"CURL_CA_BUNDLE".to_string()), "missing CA file dropped");
        assert!(!plan.remove.contains(&"NODE_EXTRA_CA_CERTS".to_string()), "real system CA kept");
    }

    #[test]
    fn a_program_finds_what_sits_beside_it() {
        let nvm = Path::new("/Users/me/.nvm/versions/node/v24.1.0/bin/claude");
        let path = path_with_program(nvm, Some(OsStr::new("/usr/bin:/bin"))).unwrap();
        assert_eq!(path, "/Users/me/.nvm/versions/node/v24.1.0/bin:/usr/bin:/bin");
        assert_eq!(path_with_program(Path::new("/usr/bin/curl"), Some(OsStr::new("/usr/bin:/bin"))), None);
        assert_eq!(path_with_program(Path::new("curl"), Some(OsStr::new("/usr/bin"))), None);
    }

    #[test]
    fn live_tcp_probe_distinguishes_listening_vs_closed_port() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let live_addr = listener.local_addr().unwrap();
        assert!(tcp_listening(live_addr));
        drop(listener);
        // A parallel test spawning a subprocess may briefly inherit the FD
        // between fork() and exec() before FD_CLOEXEC closes it.
        let closed = (0..30).any(|_| {
            if !tcp_listening(live_addr) {
                true
            } else {
                std::thread::sleep(Duration::from_millis(10));
                false
            }
        });
        assert!(closed, "port {live_addr} should stop listening after drop");
    }
}
