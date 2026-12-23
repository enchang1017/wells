//! Extended remote machine management: `~/.ssh/config` discovery, SSH failure
//! classification, cancellable login, version compatibility checks, and safe
//! remote upgrade orchestration (F43, ADR-0024).

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::process::Command as TokioCommand;
use tokio::sync::watch;
use wells_protocol::ServerStatusResult;

use crate::client::probe_daemon;
use crate::handshake::VersionInfo;
use crate::machine::{
    MachineConfig, MachineError, default_local_socket_for_alias, ensure_machine_tunnel,
    resolve_ssh_bin, stop_machine_tunnel, validate_ssh_host,
};
use crate::paths::RuntimePaths;
use crate::pid::is_process_alive;

/// Environment variable overriding the default `~/.ssh/config` path (for hermetic testing).
pub const ENV_WELLS_SSH_CONFIG: &str = "WELLS_SSH_CONFIG";

/// Maximum recursive `Include` depth when parsing SSH config files.
pub const MAX_SSH_INCLUDE_DEPTH: usize = 8;

/// Default SSH connect/probe timeout in seconds for `login`, `check`, and `upgrade`.
pub const DEFAULT_SSH_CONNECT_TIMEOUT_SECS: u64 = 10;

/// Maximum length accepted for a remote upgrade command string.
pub const MAX_UPGRADE_CMD_LEN: usize = 512;

/// Default trusted remote upgrade command executed when `--upgrade-cmd` is omitted.
pub const DEFAULT_REMOTE_UPGRADE_CMD: &str = "wells server stop && wells server start";

/// Grace period before escalating `SIGTERM` to `SIGKILL` when cancelling an SSH child.
const CANCEL_KILL_GRACE: Duration = Duration::from_millis(300);

/// Host entry discovered from `~/.ssh/config` (or an included config file).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshConfigHost {
    /// Concrete `Host` alias from SSH config (never a wildcard or negated pattern).
    pub alias: String,
    /// Optional `HostName` directive value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_name: Option<String>,
    /// Optional `User` directive value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// Optional `Port` directive value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// `IdentityFile` directives associated with this host (deduplicated, order-preserving).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub identity_files: Vec<String>,
    /// Optional `ProxyJump` directive value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_jump: Option<String>,
    /// Source SSH config file where this alias was first declared (populated by [`discover_ssh_hosts`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_file: Option<PathBuf>,
}

impl SshConfigHost {
    /// Computes the validated SSH destination string (`user@host` or `host`) for this entry.
    pub fn ssh_destination(&self) -> Result<String, MachineError> {
        let target_host = self.host_name.as_deref().unwrap_or(&self.alias);
        let raw = match self.user.as_deref() {
            Some(user) => format!("{user}@{target_host}"),
            None => target_host.to_owned(),
        };
        validate_ssh_host(&raw)
    }

    /// Converts this discovered SSH config entry into a validated [`MachineConfig`].
    ///
    /// - `alias_override`: optional machine alias (defaults to `self.alias`).
    /// - `port_override`: overrides `self.port` when provided.
    /// - `remote_socket`: optional remote Unix socket override.
    /// - `local_socket`: optional local socket override (defaults to `<socket_dir>/m-<alias>.sock`).
    pub fn to_machine_config(
        &self,
        local_paths: &RuntimePaths,
        alias_override: Option<&str>,
        port_override: Option<u16>,
        remote_socket: Option<&str>,
        local_socket_override: Option<PathBuf>,
    ) -> Result<MachineConfig, MachineError> {
        let host = self.ssh_destination()?;
        let alias = alias_override.unwrap_or(&self.alias);
        let resolved_alias = crate::machine::validate_machine_alias(alias)?;
        let local_socket = match local_socket_override {
            Some(explicit) => explicit,
            None => default_local_socket_for_alias(local_paths, &resolved_alias)?,
        };
        let port = port_override.or(self.port);
        let mut config = MachineConfig::new(
            &host,
            Some(&resolved_alias),
            port,
            remote_socket,
            local_socket,
        )?;

        if let Some(ref jump) = self.proxy_jump
            && is_safe_ssh_arg_value(jump)
        {
            config.extra_ssh_args.push("-J".to_owned());
            config.extra_ssh_args.push(jump.clone());
        }
        for identity in &self.identity_files {
            if is_safe_ssh_arg_value(identity) {
                config.extra_ssh_args.push("-i".to_owned());
                config.extra_ssh_args.push(identity.clone());
            }
        }

        Ok(config)
    }
}

/// Resolves the SSH config path honoring `WELLS_SSH_CONFIG`, then `$HOME/.ssh/config`.
pub fn default_ssh_config_path() -> PathBuf {
    if let Ok(override_path) = std::env::var(ENV_WELLS_SSH_CONFIG) {
        let trimmed = override_path.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return PathBuf::from(home).join(".ssh").join("config");
    }
    PathBuf::from(".ssh/config")
}

/// Pure, zero-I/O parser for OpenSSH `ssh_config` text.
///
/// - Supports `Host` (including multiple aliases per line), `HostName`, `User`, `Port`,
///   `IdentityFile`, and `ProxyJump`.
/// - Skips wildcard (`*`, `?`), negated (`!`), and unsafe (leading `-` or invalid) `Host` patterns.
/// - Resets active host scope on `Match` blocks so conditional rules do not bleed across sections.
/// - Supports `#` comments, double-quoted values, and both `=` and whitespace separators.
/// - Applies OpenSSH first-match-wins semantics for duplicate aliases (`IdentityFile` accumulates).
pub fn parse_ssh_config(input: &str) -> Vec<SshConfigHost> {
    let mut order: Vec<String> = Vec::new();
    let mut entries: BTreeMap<String, SshConfigHost> = BTreeMap::new();
    parse_ssh_config_into(input, None, &mut order, &mut entries);
    order
        .into_iter()
        .filter_map(|alias| entries.remove(&alias))
        .collect()
}

/// Discovers concrete SSH host entries from `config_path`, recursively resolving `Include`
/// directives up to [`MAX_SSH_INCLUDE_DEPTH`] while guarding against symlink/include cycles.
///
/// Missing config or missing included files return an empty list rather than failing.
pub fn discover_ssh_hosts(config_path: &Path) -> Result<Vec<SshConfigHost>, MachineError> {
    let mut order: Vec<String> = Vec::new();
    let mut entries: BTreeMap<String, SshConfigHost> = BTreeMap::new();
    let mut visited: HashSet<PathBuf> = HashSet::new();
    discover_ssh_hosts_recursive(config_path, 0, &mut visited, &mut order, &mut entries)?;
    Ok(order
        .into_iter()
        .filter_map(|alias| entries.remove(&alias))
        .collect())
}

fn discover_ssh_hosts_recursive(
    path: &Path,
    depth: usize,
    visited: &mut HashSet<PathBuf>,
    order: &mut Vec<String>,
    entries: &mut BTreeMap<String, SshConfigHost>,
) -> Result<(), MachineError> {
    if depth > MAX_SSH_INCLUDE_DEPTH {
        return Ok(());
    }

    let canonical = match fs::canonicalize(path) {
        Ok(c) => c,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(MachineError::InvalidSshConfig {
                path: path.to_path_buf(),
                reason: err.to_string(),
            });
        }
    };

    if !visited.insert(canonical.clone()) {
        // Cycle guard: already visited this file.
        return Ok(());
    }

    let content = match fs::read_to_string(&canonical) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(MachineError::InvalidSshConfig {
                path: canonical,
                reason: err.to_string(),
            });
        }
    };

    let base_dir = canonical
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));

    // Parse line by line, interleaving `Include` directives in document order (OpenSSH semantics).
    let mut active_hosts: Vec<String> = Vec::new();
    for raw_line in content.lines() {
        let Some((keyword, value_tokens)) = parse_ssh_config_line(raw_line) else {
            continue;
        };
        if keyword.eq_ignore_ascii_case("include") {
            for pattern in value_tokens {
                for included_path in resolve_include_pattern(&base_dir, &pattern) {
                    discover_ssh_hosts_recursive(
                        &included_path,
                        depth + 1,
                        visited,
                        order,
                        entries,
                    )?;
                }
            }
            continue;
        }
        apply_ssh_directive(
            &keyword,
            &value_tokens,
            Some(&canonical),
            &mut active_hosts,
            order,
            entries,
        );
    }

    Ok(())
}

fn parse_ssh_config_into(
    input: &str,
    source_file: Option<&Path>,
    order: &mut Vec<String>,
    entries: &mut BTreeMap<String, SshConfigHost>,
) {
    let mut active_hosts: Vec<String> = Vec::new();
    for raw_line in input.lines() {
        let Some((keyword, value_tokens)) = parse_ssh_config_line(raw_line) else {
            continue;
        };
        if keyword.eq_ignore_ascii_case("include") {
            continue;
        }
        apply_ssh_directive(
            &keyword,
            &value_tokens,
            source_file,
            &mut active_hosts,
            order,
            entries,
        );
    }
}

fn apply_ssh_directive(
    keyword: &str,
    tokens: &[String],
    source_file: Option<&Path>,
    active_hosts: &mut Vec<String>,
    order: &mut Vec<String>,
    entries: &mut BTreeMap<String, SshConfigHost>,
) {
    if keyword.eq_ignore_ascii_case("host") {
        active_hosts.clear();
        for pattern in tokens {
            if is_concrete_ssh_host_pattern(pattern) {
                if !entries.contains_key(pattern) {
                    order.push(pattern.clone());
                    entries.insert(
                        pattern.clone(),
                        SshConfigHost {
                            alias: pattern.clone(),
                            host_name: None,
                            user: None,
                            port: None,
                            identity_files: Vec::new(),
                            proxy_jump: None,
                            source_file: source_file.map(Path::to_path_buf),
                        },
                    );
                }
                if !active_hosts.contains(pattern) {
                    active_hosts.push(pattern.clone());
                }
            }
        }
        return;
    }

    if keyword.eq_ignore_ascii_case("match") {
        // Reset active host scope so conditional `Match` directives don't leak into prior `Host`.
        active_hosts.clear();
        return;
    }

    if active_hosts.is_empty() || tokens.is_empty() {
        return;
    }

    let first_val = tokens[0].trim();
    if first_val.is_empty() {
        return;
    }

    for alias in active_hosts.iter() {
        let Some(entry) = entries.get_mut(alias) else {
            continue;
        };
        if keyword.eq_ignore_ascii_case("hostname") {
            if entry.host_name.is_none() && !first_val.starts_with('-') {
                entry.host_name = Some(first_val.to_owned());
            }
        } else if keyword.eq_ignore_ascii_case("user") {
            if entry.user.is_none() && !first_val.starts_with('-') {
                entry.user = Some(first_val.to_owned());
            }
        } else if keyword.eq_ignore_ascii_case("port") {
            if entry.port.is_none()
                && let Ok(parsed_port) = first_val.parse::<u16>()
                && parsed_port > 0
            {
                entry.port = Some(parsed_port);
            }
        } else if keyword.eq_ignore_ascii_case("identityfile") {
            let expanded = first_val.to_owned();
            if !entry.identity_files.contains(&expanded) {
                entry.identity_files.push(expanded);
            }
        } else if keyword.eq_ignore_ascii_case("proxyjump")
            && entry.proxy_jump.is_none()
            && !first_val.eq_ignore_ascii_case("none")
            && !first_val.starts_with('-')
        {
            entry.proxy_jump = Some(first_val.to_owned());
        }
    }
}

fn is_concrete_ssh_host_pattern(pattern: &str) -> bool {
    if pattern.is_empty()
        || pattern.starts_with('!')
        || pattern.starts_with('-')
        || pattern.contains('*')
        || pattern.contains('?')
    {
        return false;
    }
    validate_ssh_host(pattern).is_ok()
}

fn is_safe_ssh_arg_value(val: &str) -> bool {
    !val.is_empty() && !val.starts_with('-') && !val.chars().any(|c| c.is_control() || c == '\0')
}

/// Parses a single `ssh_config` line into `(keyword, value_tokens)`.
///
/// Supports `#` comments (full-line and unquoted trailing comments after whitespace),
/// `Key=Value`, `Key = Value`, `Key Value`, and double-quoted values.
fn parse_ssh_config_line(raw_line: &str) -> Option<(String, Vec<String>)> {
    let trimmed = raw_line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }

    // Strip unquoted `#` comment preceded by whitespace.
    let mut cleaned = String::with_capacity(trimmed.len());
    let mut in_quotes = false;
    let mut prev_ws = false;
    for ch in trimmed.chars() {
        if ch == '"' {
            in_quotes = !in_quotes;
            cleaned.push(ch);
            prev_ws = false;
            continue;
        }
        if ch == '#' && !in_quotes && prev_ws {
            break;
        }
        prev_ws = ch.is_whitespace();
        cleaned.push(ch);
    }

    let line = cleaned.trim();
    if line.is_empty() {
        return None;
    }

    // Split keyword from remainder on first whitespace or `=`.
    let split_idx = line.find(|c: char| c.is_whitespace() || c == '=')?;
    let keyword = line[..split_idx].trim();
    if keyword.is_empty() || !keyword.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }

    let mut rest = line[split_idx..].trim_start();
    if let Some(after_eq) = rest.strip_prefix('=') {
        rest = after_eq.trim_start();
    }
    if rest.is_empty() {
        return None;
    }

    let tokens = tokenize_ssh_values(rest)?;
    if tokens.is_empty() {
        return None;
    }
    Some((keyword.to_owned(), tokens))
}

fn tokenize_ssh_values(input: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut had_token = false;

    for ch in input.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                had_token = true;
            }
            c if c.is_whitespace() && !in_quotes => {
                if had_token {
                    tokens.push(std::mem::take(&mut current));
                    had_token = false;
                }
            }
            c => {
                current.push(c);
                had_token = true;
            }
        }
    }

    if in_quotes {
        // Unclosed quote: malformed line, ignore safely.
        return None;
    }
    if had_token {
        tokens.push(current);
    }
    Some(tokens)
}

fn resolve_include_pattern(base_dir: &Path, pattern: &str) -> Vec<PathBuf> {
    let expanded = if let Some(rest) = pattern.strip_prefix("~/") {
        match std::env::var("HOME") {
            Ok(home) if !home.trim().is_empty() => PathBuf::from(home).join(rest),
            _ => return Vec::new(),
        }
    } else {
        let p = Path::new(pattern);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            base_dir.join(p)
        }
    };

    let Some(file_pat) = expanded.file_name().and_then(|s| s.to_str()) else {
        return Vec::new();
    };

    if !file_pat.contains('*') && !file_pat.contains('?') {
        return vec![expanded];
    }

    let Some(parent) = expanded.parent() else {
        return Vec::new();
    };
    let Ok(read_dir) = fs::read_dir(parent) else {
        return Vec::new();
    };

    let mut matches: Vec<PathBuf> = read_dir
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name();
            let name_str = name.to_str()?;
            if wildcard_match(file_pat, name_str) {
                Some(entry.path())
            } else {
                None
            }
        })
        .collect();
    matches.sort();
    matches
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(star) = star_idx {
            pi = star + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Structured classification of an SSH connection or command failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SshFailureKind {
    /// Host is unreachable, refused connection, or failed DNS resolution.
    Offline { message: String },
    /// Remote host identity / SSH host key changed (`REMOTE HOST IDENTIFICATION HAS CHANGED`).
    HostKeyChanged {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fingerprint_hint: Option<String>,
        message: String,
    },
    /// Authentication failed or interactive login credentials are required.
    AuthRequired { message: String },
    /// Operation was cancelled by user (`SIGINT` / cancel token).
    Cancelled { message: String },
    /// SSH connection or probe timed out.
    Timeout { message: String },
    /// Other non-zero SSH or remote command failure.
    Other {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        message: String,
    },
}

impl SshFailureKind {
    /// Human-readable summary message for this failure.
    pub fn message(&self) -> &str {
        match self {
            Self::Offline { message }
            | Self::HostKeyChanged { message, .. }
            | Self::AuthRequired { message }
            | Self::Cancelled { message }
            | Self::Timeout { message }
            | Self::Other { message, .. } => message,
        }
    }
}

/// Extracts an OpenSSH host key fingerprint (`SHA256:...`, `MD5:...`) or offending key line
/// from `stderr`, if present.
pub fn extract_host_key_fingerprint(stderr: &str) -> Option<String> {
    for token in stderr.split_whitespace() {
        let cleaned = token.trim_matches(|c: char| matches!(c, '.' | ',' | ';' | ')' | '('));
        if (cleaned.starts_with("SHA256:") || cleaned.starts_with("MD5:")) && cleaned.len() > 8 {
            return Some(cleaned.to_owned());
        }
    }
    for line in stderr.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("offending ") && lower.contains("key in") {
            return Some(trimmed.to_owned());
        }
    }
    None
}

fn summarize_stderr(stderr: &str, fallback: &str) -> String {
    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.chars().all(|c| c == '@'))
        .collect();
    if lines.is_empty() {
        fallback.to_owned()
    } else {
        let joined = lines.join(" | ");
        if joined.chars().count() > 240 {
            let truncated: String = joined.chars().take(240).collect();
            format!("{truncated}...")
        } else {
            joined
        }
    }
}

/// Pure classifier mapping SSH exit status, signal, stderr output, timeout, and cancellation
/// flags into a structured [`SshFailureKind`].
pub fn classify_ssh_failure(
    exit_code: Option<i32>,
    signal: Option<i32>,
    stderr: &str,
    timed_out: bool,
    cancelled: bool,
) -> SshFailureKind {
    if cancelled || signal == Some(libc::SIGINT) || exit_code == Some(130) {
        return SshFailureKind::Cancelled {
            message: "SSH operation cancelled by user".to_owned(),
        };
    }

    let lower = stderr.to_ascii_lowercase();

    // Host key identity change has top priority — never mask a MITM/key-change warning.
    if lower.contains("remote host identification has changed")
        || lower.contains("host key verification failed")
        || lower.contains("man-in-the-middle attack")
        || (lower.contains("offending ") && lower.contains("key in"))
        || lower.contains("it is also possible that a host key has just been changed")
    {
        return SshFailureKind::HostKeyChanged {
            fingerprint_hint: extract_host_key_fingerprint(stderr),
            message: summarize_stderr(
                stderr,
                "remote host identification has changed; refusing to connect",
            ),
        };
    }

    if timed_out
        || lower.contains("connection timed out")
        || lower.contains("operation timed out")
        || lower.contains("timed out")
    {
        return SshFailureKind::Timeout {
            message: summarize_stderr(stderr, "SSH connection timed out"),
        };
    }

    if lower.contains("permission denied")
        || lower.contains("authentication failed")
        || lower.contains("no more authentication methods")
        || lower.contains("too many authentication failures")
        || lower.contains("keyboard-interactive")
        || lower.contains("enter passphrase")
        || lower.contains("passphrase for key")
        || lower.contains("publickey")
    {
        return SshFailureKind::AuthRequired {
            message: summarize_stderr(stderr, "SSH authentication failed or requires login"),
        };
    }

    if lower.contains("connection refused")
        || lower.contains("no route to host")
        || lower.contains("network is unreachable")
        || lower.contains("host is down")
        || lower.contains("could not resolve hostname")
        || lower.contains("name or service not known")
        || lower.contains("nodename nor servname provided")
        || lower.contains("connection reset by peer")
        || lower.contains("connection closed by")
        || lower.contains("broken pipe")
        || lower.contains("kex_exchange_identification")
        || lower.contains("temporary failure in name resolution")
    {
        return SshFailureKind::Offline {
            message: summarize_stderr(stderr, "remote host is offline or unreachable"),
        };
    }

    if exit_code == Some(255) {
        return SshFailureKind::Offline {
            message: summarize_stderr(stderr, "SSH connection failed (exit 255)"),
        };
    }

    SshFailureKind::Other {
        exit_code,
        message: summarize_stderr(
            stderr,
            &format!(
                "SSH command failed (exit {:?}, signal {:?})",
                exit_code, signal
            ),
        ),
    }
}

/// Pure SSH execution command specification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshExecSpec {
    pub program: String,
    pub args: Vec<String>,
}

/// Builds a safe OpenSSH command invocation for probing or executing a remote command.
///
/// Security guarantees:
/// - Never disables host key checking (`StrictHostKeyChecking=no` is never emitted).
/// - Validates `config.host` before constructing arguments and always terminates options with `--`.
pub fn build_ssh_exec_spec(
    config: &MachineConfig,
    interactive: bool,
    connect_timeout_secs: u64,
    remote_args: &[&str],
) -> Result<SshExecSpec, MachineError> {
    let host = validate_ssh_host(&config.host)?;
    let program = resolve_ssh_bin(config);
    let timeout_secs = connect_timeout_secs.max(1);

    let mut args = vec![
        "-o".to_owned(),
        format!("ConnectTimeout={timeout_secs}"),
        "-o".to_owned(),
        "ServerAliveInterval=10".to_owned(),
        "-o".to_owned(),
        "ServerAliveCountMax=2".to_owned(),
    ];

    if !interactive {
        args.push("-o".to_owned());
        args.push("BatchMode=yes".to_owned());
        args.push("-o".to_owned());
        args.push("StrictHostKeyChecking=yes".to_owned());
    }

    if let Some(port) = config.port {
        args.push("-p".to_owned());
        args.push(port.to_string());
    }

    for extra in &config.extra_ssh_args {
        args.push(extra.clone());
    }

    args.push("--".to_owned());
    args.push(host);

    for arg in remote_args {
        args.push((*arg).to_owned());
    }

    Ok(SshExecSpec { program, args })
}

/// Captured result of running an SSH command with timeout & cancellation support.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshExecOutput {
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    pub cancelled: bool,
}

impl SshExecOutput {
    pub fn success(&self) -> bool {
        !self.timed_out && !self.cancelled && self.exit_code == Some(0)
    }
}

/// Terminates an entire process group (`-pid`) with `SIGTERM`, escalating to `SIGKILL` after grace.
pub(crate) async fn terminate_process_group(pid: u32, grace: Duration) {
    // SAFETY: The child was spawned with `process_group(0)`, so `-pid` targets only that child
    // and its descendants.
    let _ = unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGTERM) };
    let deadline = Instant::now() + grace;
    while is_process_alive(pid) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    if is_process_alive(pid) {
        let _ = unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGKILL) };
        let kill_deadline = Instant::now() + Duration::from_millis(300);
        while is_process_alive(pid) && Instant::now() < kill_deadline {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }
}

/// Runs `spec` in an isolated process group (`process_group(0)`) with explicit timeout and
/// cooperative cancellation via `cancel_rx`, guaranteeing zero orphan SSH processes on cancel/timeout.
pub async fn run_ssh_command_cancellable(
    spec: &SshExecSpec,
    interactive: bool,
    timeout: Duration,
    mut cancel_rx: watch::Receiver<bool>,
) -> Result<SshExecOutput, MachineError> {
    if *cancel_rx.borrow() {
        return Ok(SshExecOutput {
            exit_code: None,
            signal: None,
            stdout: String::new(),
            stderr: String::new(),
            timed_out: false,
            cancelled: true,
        });
    }

    let mut cmd = TokioCommand::new(&spec.program);
    cmd.args(&spec.args)
        .stdin(if interactive {
            Stdio::inherit()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);

    let mut child = cmd.spawn()?;
    let child_pid = child.id();

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    let stdout_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(ref mut out) = stdout_pipe {
            let _ = out.read_to_end(&mut buf).await;
        }
        String::from_utf8_lossy(&buf).into_owned()
    });
    let stderr_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(ref mut err) = stderr_pipe {
            let _ = err.read_to_end(&mut buf).await;
        }
        String::from_utf8_lossy(&buf).into_owned()
    });

    let sleep = tokio::time::sleep(timeout);
    tokio::pin!(sleep);

    let (status_opt, timed_out, cancelled) = tokio::select! {
        status_res = child.wait() => {
            (Some(status_res?), false, false)
        }
        _ = &mut sleep => {
            if let Some(pid) = child_pid {
                terminate_process_group(pid, CANCEL_KILL_GRACE).await;
            } else {
                let _ = child.kill().await;
            }
            let _ = child.wait().await;
            (None, true, false)
        }
        _ = async {
            loop {
                if *cancel_rx.borrow() {
                    break;
                }
                if cancel_rx.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        } => {
            if let Some(pid) = child_pid {
                terminate_process_group(pid, CANCEL_KILL_GRACE).await;
            } else {
                let _ = child.kill().await;
            }
            let _ = child.wait().await;
            (None, false, true)
        }
    };

    let stdout = tokio::time::timeout(Duration::from_millis(500), stdout_task)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    let stderr = tokio::time::timeout(Duration::from_millis(500), stderr_task)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();

    Ok(SshExecOutput {
        exit_code: status_opt.and_then(|s| s.code()),
        signal: status_opt.and_then(|s| s.signal()),
        stdout,
        stderr,
        timed_out,
        cancelled,
    })
}

/// Structured outcome classification of `wells machine login <alias>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum LoginOutcome {
    Connected {
        tunnel_ready: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        daemon_pid: Option<u32>,
        message: String,
    },
    Offline {
        message: String,
    },
    HostKeyChanged {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fingerprint_hint: Option<String>,
        message: String,
    },
    AuthRequired {
        message: String,
    },
    Cancelled {
        message: String,
    },
    Timeout {
        message: String,
    },
}

impl LoginOutcome {
    pub fn is_connected(&self) -> bool {
        matches!(self, Self::Connected { .. })
    }

    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled { .. })
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Connected { .. } => "connected",
            Self::Offline { .. } => "offline",
            Self::HostKeyChanged { .. } => "host_key_changed",
            Self::AuthRequired { .. } => "auth_required",
            Self::Cancelled { .. } => "cancelled",
            Self::Timeout { .. } => "timeout",
        }
    }
}

/// Complete report returned by [`login_machine`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginReport {
    pub alias: String,
    pub host: String,
    #[serde(flatten)]
    pub outcome: LoginOutcome,
}

/// Options controlling [`login_machine`].
#[derive(Debug, Clone)]
pub struct LoginOptions {
    pub interactive: bool,
    pub establish_tunnel: bool,
    pub timeout: Duration,
}

impl Default for LoginOptions {
    fn default() -> Self {
        Self {
            interactive: false,
            establish_tunnel: true,
            timeout: Duration::from_secs(DEFAULT_SSH_CONNECT_TIMEOUT_SECS),
        }
    }
}

/// Authenticates and verifies connectivity to a registered remote machine over SSH,
/// optionally establishing its local Unix socket tunnel.
///
/// Supports cooperative cancellation via `cancel_rx` with zero orphan SSH processes and never
/// mutates `machines.json`.
pub async fn login_machine(
    exe_path: Option<&Path>,
    local_paths: &RuntimePaths,
    config: &MachineConfig,
    options: LoginOptions,
    cancel_rx: watch::Receiver<bool>,
) -> Result<LoginReport, MachineError> {
    let connect_secs = options.timeout.as_secs().max(1);
    let spec = build_ssh_exec_spec(config, options.interactive, connect_secs, &["true"])?;
    let output = run_ssh_command_cancellable(
        &spec,
        options.interactive,
        options.timeout,
        cancel_rx.clone(),
    )
    .await?;

    if !output.success() {
        let failure = classify_ssh_failure(
            output.exit_code,
            output.signal,
            &output.stderr,
            output.timed_out,
            output.cancelled,
        );
        let outcome = match failure {
            SshFailureKind::Offline { message } => LoginOutcome::Offline { message },
            SshFailureKind::HostKeyChanged {
                fingerprint_hint,
                message,
            } => LoginOutcome::HostKeyChanged {
                fingerprint_hint,
                message,
            },
            SshFailureKind::AuthRequired { message } => LoginOutcome::AuthRequired { message },
            SshFailureKind::Cancelled { message } => LoginOutcome::Cancelled { message },
            SshFailureKind::Timeout { message } => LoginOutcome::Timeout { message },
            SshFailureKind::Other { message, .. } => LoginOutcome::Offline { message },
        };
        return Ok(LoginReport {
            alias: config.alias.clone(),
            host: config.host.clone(),
            outcome,
        });
    }

    if *cancel_rx.borrow() {
        return Ok(LoginReport {
            alias: config.alias.clone(),
            host: config.host.clone(),
            outcome: LoginOutcome::Cancelled {
                message: "login cancelled before establishing tunnel".to_owned(),
            },
        });
    }

    if !options.establish_tunnel {
        return Ok(LoginReport {
            alias: config.alias.clone(),
            host: config.host.clone(),
            outcome: LoginOutcome::Connected {
                tunnel_ready: false,
                daemon_pid: None,
                message: "SSH authentication succeeded (tunnel setup skipped)".to_owned(),
            },
        });
    }

    // Attempt to establish or reuse the local forwarded tunnel, respecting cancellation.
    if let Some(exe) = exe_path {
        let tunnel_timeout = options.timeout.min(Duration::from_secs(5));
        let mut cancel_watch = cancel_rx.clone();
        let ensure_fut = ensure_machine_tunnel(exe, local_paths, config, tunnel_timeout);
        tokio::select! {
            res = ensure_fut => {
                if res.is_err() {
                    let _ = stop_machine_tunnel(local_paths, &config.alias, Duration::from_secs(2)).await;
                }
            }
            _ = async {
                loop {
                    if *cancel_watch.borrow() {
                        break;
                    }
                    if cancel_watch.changed().await.is_err() {
                        std::future::pending::<()>().await;
                    }
                }
            } => {
                let _ = stop_machine_tunnel(local_paths, &config.alias, Duration::from_secs(2)).await;
                return Ok(LoginReport {
                    alias: config.alias.clone(),
                    host: config.host.clone(),
                    outcome: LoginOutcome::Cancelled {
                        message: "login cancelled while establishing tunnel".to_owned(),
                    },
                });
            }
        }
    }

    match probe_daemon(&config.local_socket, Duration::from_secs(2)).await {
        Ok(Some(status)) => Ok(LoginReport {
            alias: config.alias.clone(),
            host: config.host.clone(),
            outcome: LoginOutcome::Connected {
                tunnel_ready: true,
                daemon_pid: Some(status.pid),
                message: format!(
                    "SSH connected and remote daemon online (pid {}, protocol {})",
                    status.pid, status.protocol_version
                ),
            },
        }),
        _ => Ok(LoginReport {
            alias: config.alias.clone(),
            host: config.host.clone(),
            outcome: LoginOutcome::Connected {
                tunnel_ready: false,
                daemon_pid: None,
                message: "SSH authentication succeeded, but remote wells daemon is not responding"
                    .to_owned(),
            },
        }),
    }
}

/// Structured compatibility verdict between local `wells` and a remote machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompatibilityStatus {
    /// Local and remote protocol & binary versions match exactly.
    Compatible,
    /// Protocol major version is compatible, but minor/patch or binary version differs.
    UpgradeRecommended,
    /// Protocol major version differs (or invalid protocol); requests may fail.
    IncompatibleProtocol,
    /// SSH host is reachable, but the remote `wells` daemon is not running or not installed.
    RemoteDaemonOffline,
    /// Remote SSH host key changed; refusing to connect.
    HostKeyChanged,
    /// Remote host is offline, timed out, or SSH authentication failed.
    Unreachable,
}

impl CompatibilityStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Compatible => "compatible",
            Self::UpgradeRecommended => "upgrade_recommended",
            Self::IncompatibleProtocol => "incompatible_protocol",
            Self::RemoteDaemonOffline => "remote_daemon_offline",
            Self::HostKeyChanged => "host_key_changed",
            Self::Unreachable => "unreachable",
        }
    }

    pub fn is_compatible(self) -> bool {
        matches!(self, Self::Compatible)
    }
}

/// Structured report returned by `wells machine check <alias>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompatibilityReport {
    pub alias: String,
    pub host: String,
    pub status: CompatibilityStatus,
    pub local_protocol_version: String,
    pub local_binary_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_protocol_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_server_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_binary_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_cli_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint_hint: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_action: Option<String>,
}

/// Parses a `MAJOR.MINOR.PATCH` version prefix (ignoring optional `-prerelease`/`+build` suffixes).
pub fn parse_semver_triple(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
    let before_dash = trimmed.split_once('-').map_or(trimmed, |(left, _)| left);
    let core = before_dash
        .split_once('+')
        .map_or(before_dash, |(left, _)| left);
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Pure compatibility evaluator comparing local [`VersionInfo`] against a remote daemon's
/// [`ServerStatusResult`].
///
/// Rules:
/// - Handles legacy daemons omitting `binary_version` by falling back to `server_version`.
/// - Exact protocol + binary match -> [`CompatibilityStatus::Compatible`].
/// - Different protocol major version (or unparseable differing/empty protocol) ->
///   [`CompatibilityStatus::IncompatibleProtocol`].
/// - Same protocol major version with minor/patch or binary mismatch ->
///   [`CompatibilityStatus::UpgradeRecommended`].
pub fn evaluate_remote_compatibility(
    alias: &str,
    host: &str,
    local: &VersionInfo,
    remote_status: &ServerStatusResult,
) -> CompatibilityReport {
    let remote = VersionInfo::from_status(remote_status);
    let local_proto = local.protocol.trim().to_owned();
    let local_bin = local.binary.trim().to_owned();
    let remote_proto = remote.protocol.trim().to_owned();
    let remote_bin = remote.binary.trim().to_owned();
    let remote_server = remote_status.server_version.trim().to_owned();

    let (status, message, recommended_action) = if remote_proto.is_empty() {
        (
            CompatibilityStatus::IncompatibleProtocol,
            format!(
                "remote daemon reported an empty protocol version (local protocol {local_proto})"
            ),
            Some(format!("wells machine upgrade {alias}")),
        )
    } else if local_proto == remote_proto && local_bin == remote_bin {
        (
            CompatibilityStatus::Compatible,
            format!("remote daemon matches local version {local_bin} (protocol {local_proto})"),
            None,
        )
    } else if local_proto == remote_proto {
        (
            CompatibilityStatus::UpgradeRecommended,
            format!(
                "remote binary {remote_bin} differs from local {local_bin} (protocol {local_proto} matches)"
            ),
            Some(format!("wells machine upgrade {alias}")),
        )
    } else {
        match (
            parse_semver_triple(&local_proto),
            parse_semver_triple(&remote_proto),
        ) {
            (Some((l_maj, _, _)), Some((r_maj, _, _))) if l_maj == r_maj => (
                CompatibilityStatus::UpgradeRecommended,
                format!(
                    "remote protocol {remote_proto} differs in minor/patch from local {local_proto} (binary local={local_bin}, remote={remote_bin})"
                ),
                Some(format!("wells machine upgrade {alias}")),
            ),
            _ => (
                CompatibilityStatus::IncompatibleProtocol,
                format!(
                    "remote protocol {remote_proto} is incompatible with local protocol {local_proto} (binary local={local_bin}, remote={remote_bin})"
                ),
                Some(format!("wells machine upgrade {alias}")),
            ),
        }
    };

    CompatibilityReport {
        alias: alias.to_owned(),
        host: host.to_owned(),
        status,
        local_protocol_version: local_proto,
        local_binary_version: local_bin,
        remote_protocol_version: Some(remote_proto),
        remote_server_version: (!remote_server.is_empty()).then_some(remote_server),
        remote_binary_version: (!remote_bin.is_empty()).then_some(remote_bin),
        remote_cli_version: None,
        fingerprint_hint: None,
        message,
        recommended_action,
    }
}

/// Parses a `wells --version` stdout line (e.g. `"wells 0.1.0"` or `"0.1.0"`).
pub fn parse_wells_version_output(stdout: &str) -> Option<String> {
    let first_line = stdout.lines().map(str::trim).find(|l| !l.is_empty())?;
    let candidate = first_line
        .strip_prefix("wells ")
        .or_else(|| first_line.strip_prefix("wells-cli "))
        .unwrap_or(first_line)
        .trim();
    if candidate.is_empty()
        || candidate.len() > 64
        || candidate
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    Some(candidate.to_owned())
}

/// Checks compatibility between the local `wells` binary and a registered remote machine.
///
/// 1. If `config.local_socket` is already responding to `server.status`, evaluates directly.
/// 2. Otherwise probes SSH (`wells --version`) to distinguish `HostKeyChanged`, `Unreachable`,
///    and `RemoteDaemonOffline`, and attempts tunnel establishment only when SSH succeeds.
pub async fn check_machine_compatibility(
    exe_path: Option<&Path>,
    local_paths: &RuntimePaths,
    config: &MachineConfig,
    timeout: Duration,
    cancel_rx: watch::Receiver<bool>,
) -> Result<CompatibilityReport, MachineError> {
    let local = VersionInfo::current();

    // Fast path: if the local forwarded socket already answers `server.status`, use it directly.
    if config.local_socket.exists()
        && let Ok(Some(status)) =
            probe_daemon(&config.local_socket, timeout.min(Duration::from_secs(2))).await
    {
        return Ok(evaluate_remote_compatibility(
            &config.alias,
            &config.host,
            &local,
            &status,
        ));
    }

    // Probe SSH connectivity + remote CLI version before launching any tunnel supervisor.
    let connect_secs = timeout.as_secs().max(1);
    let spec = build_ssh_exec_spec(
        config,
        false,
        connect_secs,
        &[config.remote_wells_program(), "--version"],
    )?;
    let probe_out = run_ssh_command_cancellable(&spec, false, timeout, cancel_rx).await?;

    let remote_cli_version = if probe_out.success() {
        parse_wells_version_output(&probe_out.stdout)
    } else {
        let failure = classify_ssh_failure(
            probe_out.exit_code,
            probe_out.signal,
            &probe_out.stderr,
            probe_out.timed_out,
            probe_out.cancelled,
        );
        match failure {
            SshFailureKind::HostKeyChanged {
                fingerprint_hint,
                message,
            } => {
                return Ok(CompatibilityReport {
                    alias: config.alias.clone(),
                    host: config.host.clone(),
                    status: CompatibilityStatus::HostKeyChanged,
                    local_protocol_version: local.protocol,
                    local_binary_version: local.binary,
                    remote_protocol_version: None,
                    remote_server_version: None,
                    remote_binary_version: None,
                    remote_cli_version: None,
                    fingerprint_hint,
                    message,
                    recommended_action: Some(
                        "Verify the remote host key fingerprint before updating ~/.ssh/known_hosts"
                            .to_owned(),
                    ),
                });
            }
            SshFailureKind::Offline { message }
            | SshFailureKind::Timeout { message }
            | SshFailureKind::AuthRequired { message }
            | SshFailureKind::Cancelled { message } => {
                return Ok(CompatibilityReport {
                    alias: config.alias.clone(),
                    host: config.host.clone(),
                    status: CompatibilityStatus::Unreachable,
                    local_protocol_version: local.protocol,
                    local_binary_version: local.binary,
                    remote_protocol_version: None,
                    remote_server_version: None,
                    remote_binary_version: None,
                    remote_cli_version: None,
                    fingerprint_hint: None,
                    message,
                    recommended_action: Some(format!("wells machine login {}", config.alias)),
                });
            }
            SshFailureKind::Other {
                exit_code,
                ref message,
            } => {
                // Exit 127 ("command not found") means SSH reached the host, but `wells` isn't installed/in PATH.
                if exit_code == Some(127)
                    || probe_out
                        .stderr
                        .to_ascii_lowercase()
                        .contains("command not found")
                {
                    return Ok(CompatibilityReport {
                        alias: config.alias.clone(),
                        host: config.host.clone(),
                        status: CompatibilityStatus::RemoteDaemonOffline,
                        local_protocol_version: local.protocol,
                        local_binary_version: local.binary,
                        remote_protocol_version: None,
                        remote_server_version: None,
                        remote_binary_version: None,
                        remote_cli_version: None,
                        fingerprint_hint: None,
                        message: format!(
                            "SSH reached host, but `wells` binary was not found on remote host ({message})"
                        ),
                        recommended_action: Some(format!(
                            "Install `wells` on {} or pass --upgrade-cmd to `wells machine upgrade {}`",
                            config.host, config.alias
                        )),
                    });
                }
                return Ok(CompatibilityReport {
                    alias: config.alias.clone(),
                    host: config.host.clone(),
                    status: CompatibilityStatus::Unreachable,
                    local_protocol_version: local.protocol,
                    local_binary_version: local.binary,
                    remote_protocol_version: None,
                    remote_server_version: None,
                    remote_binary_version: None,
                    remote_cli_version: None,
                    fingerprint_hint: None,
                    message: message.clone(),
                    recommended_action: Some(format!("wells machine login {}", config.alias)),
                });
            }
        }
    };

    // SSH succeeded; try to bring up tunnel (if exe_path is available) and probe remote daemon.
    if let Some(exe) = exe_path {
        let tunnel_timeout = timeout.min(Duration::from_secs(3));
        if ensure_machine_tunnel(exe, local_paths, config, tunnel_timeout)
            .await
            .is_err()
        {
            let _ = stop_machine_tunnel(local_paths, &config.alias, Duration::from_secs(2)).await;
        }
    }

    if let Ok(Some(status)) =
        probe_daemon(&config.local_socket, timeout.min(Duration::from_secs(2))).await
    {
        let mut report =
            evaluate_remote_compatibility(&config.alias, &config.host, &local, &status);
        report.remote_cli_version = remote_cli_version;
        return Ok(report);
    }

    Ok(CompatibilityReport {
        alias: config.alias.clone(),
        host: config.host.clone(),
        status: CompatibilityStatus::RemoteDaemonOffline,
        local_protocol_version: local.protocol,
        local_binary_version: local.binary,
        remote_protocol_version: None,
        remote_server_version: None,
        remote_binary_version: None,
        remote_cli_version,
        fingerprint_hint: None,
        message: "SSH host is reachable, but remote `wells` daemon is not running".to_owned(),
        recommended_action: Some(format!("wells machine upgrade {}", config.alias)),
    })
}

/// Validates a remote upgrade command string before putting it into an [`UpgradePlan`].
///
/// Rejects empty strings, overly long commands, control characters / newlines / NUL, and
/// subshell substitution tokens (`` ` `` and `$(`) to prevent accidental shell injection.
pub fn validate_upgrade_command(raw: &str) -> Result<String, MachineError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(MachineError::InvalidUpgradeCommand {
            reason: "upgrade command must not be empty".to_owned(),
        });
    }
    if trimmed.len() > MAX_UPGRADE_CMD_LEN {
        return Err(MachineError::InvalidUpgradeCommand {
            reason: format!(
                "upgrade command exceeds maximum length of {MAX_UPGRADE_CMD_LEN} bytes"
            ),
        });
    }
    if trimmed.chars().any(|c| c.is_control() || c == '\0') {
        return Err(MachineError::InvalidUpgradeCommand {
            reason: "upgrade command must not contain control characters or newlines".to_owned(),
        });
    }
    if trimmed.contains('`') || trimmed.contains("$(") {
        return Err(MachineError::InvalidUpgradeCommand {
            reason: "upgrade command must not contain subshell substitution (`...` or $(...))"
                .to_owned(),
        });
    }
    Ok(trimmed.to_owned())
}

/// Validated, previewable plan for upgrading a remote `wells` installation/daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpgradePlan {
    pub alias: String,
    pub host: String,
    pub ssh_program: String,
    pub ssh_args: Vec<String>,
    pub remote_command: String,
    pub dry_run: bool,
    pub before_status: CompatibilityStatus,
    pub local_protocol_version: String,
    pub local_binary_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_protocol_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_binary_version: Option<String>,
}

/// Pure builder validating and assembling an [`UpgradePlan`] from a [`MachineConfig`] and
/// pre-upgrade [`CompatibilityReport`].
///
/// Refuses to construct an execution plan if `before.status == CompatibilityStatus::HostKeyChanged`.
pub fn build_upgrade_plan(
    config: &MachineConfig,
    before: &CompatibilityReport,
    upgrade_cmd: Option<&str>,
    dry_run: bool,
    connect_timeout_secs: u64,
) -> Result<UpgradePlan, MachineError> {
    if before.status == CompatibilityStatus::HostKeyChanged {
        return Err(MachineError::InvalidUpgradeCommand {
            reason: "refusing to plan upgrade while remote host key identity has changed"
                .to_owned(),
        });
    }

    let remote_command = match upgrade_cmd {
        Some(custom) => validate_upgrade_command(custom)?,
        None => DEFAULT_REMOTE_UPGRADE_CMD.to_owned(),
    };

    let spec = build_ssh_exec_spec(config, false, connect_timeout_secs, &[&remote_command])?;
    Ok(UpgradePlan {
        alias: config.alias.clone(),
        host: config.host.clone(),
        ssh_program: spec.program,
        ssh_args: spec.args,
        remote_command,
        dry_run,
        before_status: before.status,
        local_protocol_version: before.local_protocol_version.clone(),
        local_binary_version: before.local_binary_version.clone(),
        remote_protocol_version: before.remote_protocol_version.clone(),
        remote_binary_version: before.remote_binary_version.clone(),
    })
}

/// Structured outcome of `wells machine upgrade <alias>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpgradeOutcome {
    /// `--dry-run` preview returned without modifying the remote host.
    DryRun,
    /// Remote daemon was already compatible (no-op unless `--force`).
    AlreadyCompatible,
    /// Remote upgrade command succeeded and post-upgrade verification confirmed compatibility.
    Upgraded,
    /// Aborted because the remote SSH host key changed.
    RefusedHostKeyChanged,
    /// Aborted because the remote host was unreachable/offline.
    Unreachable,
    /// Upgrade command failed or was cancelled/timed out.
    Failed,
    /// Upgrade command exited 0, but post-upgrade version check still reported a mismatch/offline state.
    VerificationMismatch,
}

impl UpgradeOutcome {
    pub fn is_success(self) -> bool {
        matches!(
            self,
            Self::DryRun | Self::AlreadyCompatible | Self::Upgraded
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::DryRun => "dry_run",
            Self::AlreadyCompatible => "already_compatible",
            Self::Upgraded => "upgraded",
            Self::RefusedHostKeyChanged => "refused_host_key_changed",
            Self::Unreachable => "unreachable",
            Self::Failed => "failed",
            Self::VerificationMismatch => "verification_mismatch",
        }
    }
}

/// Complete report returned by [`upgrade_machine`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpgradeReport {
    pub alias: String,
    pub host: String,
    pub outcome: UpgradeOutcome,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<UpgradePlan>,
    pub before: CompatibilityReport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<CompatibilityReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_stdout: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_stderr: Option<String>,
}

/// Options controlling [`upgrade_machine`].
#[derive(Debug, Clone)]
pub struct UpgradeOptions {
    pub dry_run: bool,
    pub force: bool,
    pub upgrade_cmd: Option<String>,
    pub timeout: Duration,
}

impl Default for UpgradeOptions {
    fn default() -> Self {
        Self {
            dry_run: false,
            force: false,
            upgrade_cmd: None,
            timeout: Duration::from_secs(30),
        }
    }
}

/// Safely previews or executes a remote `wells` upgrade and re-verifies compatibility afterward.
pub async fn upgrade_machine(
    exe_path: Option<&Path>,
    local_paths: &RuntimePaths,
    config: &MachineConfig,
    options: UpgradeOptions,
    cancel_rx: watch::Receiver<bool>,
) -> Result<UpgradeReport, MachineError> {
    // Validate custom upgrade command up-front before touching the network/SSH.
    let validated_cmd = match options.upgrade_cmd.as_deref() {
        Some(raw) => Some(validate_upgrade_command(raw)?),
        None => None,
    };

    let before = check_machine_compatibility(
        exe_path,
        local_paths,
        config,
        options.timeout,
        cancel_rx.clone(),
    )
    .await?;

    if before.status == CompatibilityStatus::HostKeyChanged {
        return Ok(UpgradeReport {
            alias: config.alias.clone(),
            host: config.host.clone(),
            outcome: UpgradeOutcome::RefusedHostKeyChanged,
            message: format!("refusing to upgrade {}: {}", config.alias, before.message),
            plan: None,
            before,
            after: None,
            command_stdout: None,
            command_stderr: None,
        });
    }

    if before.status == CompatibilityStatus::Unreachable {
        return Ok(UpgradeReport {
            alias: config.alias.clone(),
            host: config.host.clone(),
            outcome: UpgradeOutcome::Unreachable,
            message: format!(
                "cannot upgrade unreachable machine {}: {}",
                config.alias, before.message
            ),
            plan: None,
            before,
            after: None,
            command_stdout: None,
            command_stderr: None,
        });
    }

    let connect_secs = options.timeout.as_secs().max(1);
    let plan = build_upgrade_plan(
        config,
        &before,
        validated_cmd.as_deref(),
        options.dry_run,
        connect_secs,
    )?;

    if options.dry_run {
        return Ok(UpgradeReport {
            alias: config.alias.clone(),
            host: config.host.clone(),
            outcome: UpgradeOutcome::DryRun,
            message: format!(
                "dry-run: would run `{}` on {} ({})",
                plan.remote_command, config.alias, config.host
            ),
            plan: Some(plan),
            before,
            after: None,
            command_stdout: None,
            command_stderr: None,
        });
    }

    if before.status == CompatibilityStatus::Compatible && !options.force {
        return Ok(UpgradeReport {
            alias: config.alias.clone(),
            host: config.host.clone(),
            outcome: UpgradeOutcome::AlreadyCompatible,
            message: format!(
                "machine {} is already compatible ({}); pass --force to re-run upgrade",
                config.alias, before.local_binary_version
            ),
            plan: Some(plan),
            before,
            after: None,
            command_stdout: None,
            command_stderr: None,
        });
    }

    let exec_spec = SshExecSpec {
        program: plan.ssh_program.clone(),
        args: plan.ssh_args.clone(),
    };
    let output =
        run_ssh_command_cancellable(&exec_spec, false, options.timeout, cancel_rx.clone()).await?;

    let stdout_opt = (!output.stdout.trim().is_empty()).then(|| output.stdout.trim().to_owned());
    let stderr_opt = (!output.stderr.trim().is_empty()).then(|| output.stderr.trim().to_owned());

    if !output.success() {
        let failure = classify_ssh_failure(
            output.exit_code,
            output.signal,
            &output.stderr,
            output.timed_out,
            output.cancelled,
        );
        let outcome = match failure {
            SshFailureKind::HostKeyChanged { .. } => UpgradeOutcome::RefusedHostKeyChanged,
            SshFailureKind::Offline { .. } => UpgradeOutcome::Unreachable,
            _ => UpgradeOutcome::Failed,
        };
        return Ok(UpgradeReport {
            alias: config.alias.clone(),
            host: config.host.clone(),
            outcome,
            message: format!("remote upgrade failed: {}", failure.message()),
            plan: Some(plan),
            before,
            after: None,
            command_stdout: stdout_opt,
            command_stderr: stderr_opt,
        });
    }

    // Tear down any stale local tunnel supervisor so post-upgrade verification talks to the
    // freshly restarted remote daemon.
    let _ = stop_machine_tunnel(local_paths, &config.alias, Duration::from_secs(2)).await;

    let after =
        check_machine_compatibility(exe_path, local_paths, config, options.timeout, cancel_rx)
            .await?;

    if after.status == CompatibilityStatus::Compatible {
        Ok(UpgradeReport {
            alias: config.alias.clone(),
            host: config.host.clone(),
            outcome: UpgradeOutcome::Upgraded,
            message: format!(
                "upgraded {} and verified compatibility ({})",
                config.alias, after.local_binary_version
            ),
            plan: Some(plan),
            before,
            after: Some(after),
            command_stdout: stdout_opt,
            command_stderr: stderr_opt,
        })
    } else {
        Ok(UpgradeReport {
            alias: config.alias.clone(),
            host: config.host.clone(),
            outcome: UpgradeOutcome::VerificationMismatch,
            message: format!(
                "upgrade command succeeded, but post-upgrade verification reported {}: {}",
                after.status.label(),
                after.message
            ),
            plan: Some(plan),
            before,
            after: Some(after),
            command_stdout: stdout_opt,
            command_stderr: stderr_opt,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::MachineRegistry;

    fn test_paths(root: &Path) -> RuntimePaths {
        RuntimePaths {
            socket_path: root.join("d.sock"),
            pid_path: root.join("daemon.pid"),
            state_dir: root.join("st"),
            log_dir: root.join("lg"),
        }
    }

    fn status(protocol: &str, server: &str, binary: &str) -> ServerStatusResult {
        ServerStatusResult {
            protocol_version: protocol.to_owned(),
            server_version: server.to_owned(),
            binary_version: binary.to_owned(),
            pid: 42,
            uptime_ms: 1000,
            session_count: 1,
            running_session_count: 1,
            socket_path: "/tmp/wells/daemon.sock".to_owned(),
        }
    }

    #[test]
    fn ssh_config_parser_handles_multi_host_wildcards_quotes_comments_equals_and_duplicates() {
        let cfg = r#"
# Top-level comment
Host *
    User fallback-ignored
    ServerAliveInterval 60

Host gpu-01 gpu-02 *.internal !gpu-bad -unsafe
    HostName 10.20.30.40
    User=alice
    Port = 2222
    IdentityFile "~/.ssh/my key/id_ed25519"
    ProxyJump bastion.corp # trailing comment

# Duplicate alias follows OpenSSH first-match-wins for single values, accumulates IdentityFile
Host gpu-01
    HostName 99.99.99.99
    User bob
    Port 9999
    IdentityFile ~/.ssh/id_second
    IdentityFile "~/.ssh/my key/id_ed25519"

Match host gpu-01 exec "true"
    User should-not-bleed
    Port 3333

Host devbox
    HostName=devbox.internal
    User "charlie"
    Port not-a-number
    ProxyJump none

# Malformed lines should be ignored safely
Host "unclosed-quote
=broken
JustAKeywordWithoutValue
"#;

        let hosts = parse_ssh_config(cfg);
        assert_eq!(hosts.len(), 3, "expected gpu-01, gpu-02, devbox: {hosts:?}");

        assert_eq!(hosts[0].alias, "gpu-01");
        assert_eq!(hosts[0].host_name.as_deref(), Some("10.20.30.40"));
        assert_eq!(hosts[0].user.as_deref(), Some("alice"));
        assert_eq!(hosts[0].port, Some(2222));
        assert_eq!(hosts[0].proxy_jump.as_deref(), Some("bastion.corp"));
        assert_eq!(
            hosts[0].identity_files,
            vec![
                "~/.ssh/my key/id_ed25519".to_owned(),
                "~/.ssh/id_second".to_owned(),
            ]
        );
        assert_eq!(hosts[0].ssh_destination().unwrap(), "alice@10.20.30.40");

        assert_eq!(hosts[1].alias, "gpu-02");
        assert_eq!(hosts[1].host_name.as_deref(), Some("10.20.30.40"));
        assert_eq!(hosts[1].user.as_deref(), Some("alice"));
        assert_eq!(hosts[1].port, Some(2222));

        assert_eq!(hosts[2].alias, "devbox");
        assert_eq!(hosts[2].host_name.as_deref(), Some("devbox.internal"));
        assert_eq!(hosts[2].user.as_deref(), Some("charlie"));
        assert_eq!(hosts[2].port, None);
        assert_eq!(hosts[2].proxy_jump, None);
        assert_eq!(
            hosts[2].ssh_destination().unwrap(),
            "charlie@devbox.internal"
        );
    }

    #[test]
    fn discover_ssh_hosts_resolves_includes_globs_and_prevents_cycles() {
        let root = PathBuf::from(format!("/tmp/w-sshcfg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let conf_d = root.join("conf.d");
        fs::create_dir_all(&conf_d).unwrap();

        let main_cfg = root.join("config");
        let a_cfg = conf_d.join("01-a.conf");
        let b_cfg = conf_d.join("02-b.conf");

        fs::write(
            &main_cfg,
            "Include conf.d/*.conf\nInclude missing-dir/*.conf\n\nHost main-box\n  HostName 10.0.0.1\n  User ops\n",
        )
        .unwrap();
        // Include cycle back to main config must terminate cleanly without duplicating/looping.
        fs::write(
            &a_cfg,
            format!(
                "Include {}\nHost alpha-box\n  HostName 10.0.0.2\n  Port 2201\n",
                main_cfg.display()
            ),
        )
        .unwrap();
        fs::write(
            &b_cfg,
            "Host beta-box\n  HostName 10.0.0.3\n  User dev\n  ProxyJump jump-host\n",
        )
        .unwrap();

        let hosts = discover_ssh_hosts(&main_cfg).expect("discover ssh hosts");
        let aliases: Vec<&str> = hosts.iter().map(|h| h.alias.as_str()).collect();
        assert_eq!(aliases, vec!["alpha-box", "beta-box", "main-box"]);
        assert_eq!(hosts[0].port, Some(2201));
        assert_eq!(hosts[1].proxy_jump.as_deref(), Some("jump-host"));
        assert_eq!(hosts[2].user.as_deref(), Some("ops"));

        // Missing file yields empty list gracefully.
        let missing = discover_ssh_hosts(&root.join("does-not-exist")).expect("missing ok");
        assert!(missing.is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ssh_failure_classifier_distinguishes_offline_host_key_auth_cancel_and_timeout() {
        // Host key changed (standard OpenSSH warning + SHA256 fingerprint).
        let host_key_stderr = r#"
@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@
@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @
@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@
IT IS POSSIBLE THAT SOMEONE IS DOING SOMETHING NASTY!
The fingerprint for the ED25519 key sent by the remote host is
SHA256:AbCdEfGhIjKlMnOpQrStUvWxYz0123456789+/abcde.
Offending ED25519 key in /Users/dev/.ssh/known_hosts:14
Host key verification failed.
"#;
        match classify_ssh_failure(Some(255), None, host_key_stderr, false, false) {
            SshFailureKind::HostKeyChanged {
                fingerprint_hint,
                message,
            } => {
                assert_eq!(
                    fingerprint_hint.as_deref(),
                    Some("SHA256:AbCdEfGhIjKlMnOpQrStUvWxYz0123456789+/abcde")
                );
                assert!(message.contains("REMOTE HOST IDENTIFICATION HAS CHANGED"));
            }
            other => panic!("expected HostKeyChanged, got {other:?}"),
        }

        // Offline / connection refused & DNS failure.
        for offline_err in [
            "ssh: connect to host 10.0.0.9 port 22: Connection refused",
            "ssh: Could not resolve hostname gpu-missing.internal: nodename nor servname provided",
            "ssh: connect to host 10.0.0.9 port 22: No route to host",
            "kex_exchange_identification: Connection closed by remote host",
        ] {
            assert!(
                matches!(
                    classify_ssh_failure(Some(255), None, offline_err, false, false),
                    SshFailureKind::Offline { .. }
                ),
                "expected Offline for {offline_err:?}"
            );
        }

        // Authentication failure.
        for auth_err in [
            "alice@gpu: Permission denied (publickey,password).",
            "Received disconnect from 10.0.0.9: Too many authentication failures",
            "Enter passphrase for key '/Users/dev/.ssh/id_ed25519':",
        ] {
            assert!(
                matches!(
                    classify_ssh_failure(Some(255), None, auth_err, false, false),
                    SshFailureKind::AuthRequired { .. }
                ),
                "expected AuthRequired for {auth_err:?}"
            );
        }

        // Timeout (both explicit flag and OpenSSH stderr).
        assert!(matches!(
            classify_ssh_failure(None, None, "", true, false),
            SshFailureKind::Timeout { .. }
        ));
        assert!(matches!(
            classify_ssh_failure(
                Some(255),
                None,
                "ssh: connect to host 10.0.0.9 port 22: Operation timed out",
                false,
                false
            ),
            SshFailureKind::Timeout { .. }
        ));

        // Cancellation (explicit flag, SIGINT signal, or exit code 130).
        assert!(matches!(
            classify_ssh_failure(None, None, "", false, true),
            SshFailureKind::Cancelled { .. }
        ));
        assert!(matches!(
            classify_ssh_failure(None, Some(libc::SIGINT), "", false, false),
            SshFailureKind::Cancelled { .. }
        ));
        assert!(matches!(
            classify_ssh_failure(Some(130), None, "", false, false),
            SshFailureKind::Cancelled { .. }
        ));
    }

    #[test]
    fn machine_rename_validates_alias_preserves_fields_and_updates_default_socket() {
        let root = PathBuf::from(format!("/tmp/w-mren-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let paths = test_paths(&root);

        let mut reg = MachineRegistry::new();
        let default_sock = default_local_socket_for_alias(&paths, "alpha").unwrap();
        let mut alpha = MachineConfig::new(
            "alice@alpha.internal",
            Some("alpha"),
            Some(2222),
            Some("/tmp/remote-wells/daemon.sock"),
            default_sock,
        )
        .unwrap();
        alpha.extra_ssh_args = vec!["-J".to_owned(), "bastion".to_owned()];

        let custom_sock = root.join("custom-beta.sock");
        let beta = MachineConfig::new(
            "bob@beta.internal",
            Some("beta"),
            None,
            None,
            custom_sock.clone(),
        )
        .unwrap();

        reg.add_for_runtime(alpha.clone(), &paths).unwrap();
        reg.add_for_runtime(beta.clone(), &paths).unwrap();

        // Reject reserved "local", invalid chars, duplicate target, missing source, same alias.
        assert!(matches!(
            reg.rename("alpha", "local", Some(&paths)),
            Err(MachineError::InvalidAlias { .. })
        ));
        assert!(matches!(
            reg.rename("alpha", "bad/alias", Some(&paths)),
            Err(MachineError::InvalidAlias { .. })
        ));
        assert!(matches!(
            reg.rename("alpha", "beta", Some(&paths)),
            Err(MachineError::DuplicateAlias { .. })
        ));
        assert!(matches!(
            reg.rename("missing", "gamma", Some(&paths)),
            Err(MachineError::MachineNotFound { .. })
        ));
        assert!(matches!(
            reg.rename("alpha", "ALPHA", Some(&paths)),
            Err(MachineError::InvalidAlias { .. })
        ));

        // Valid rename of default-socket machine updates alias + default local socket and preserves fields.
        let res = reg
            .rename("alpha", "gpu-prod", Some(&paths))
            .expect("rename alpha -> gpu-prod");
        assert!(res.local_socket_changed);
        assert_eq!(res.new_config.alias, "gpu-prod");
        assert_eq!(res.new_config.host, alpha.host);
        assert_eq!(res.new_config.port, alpha.port);
        assert_eq!(res.new_config.remote_socket, alpha.remote_socket);
        assert_eq!(res.new_config.extra_ssh_args, alpha.extra_ssh_args);
        assert_eq!(
            res.new_config.local_socket,
            default_local_socket_for_alias(&paths, "gpu-prod").unwrap()
        );
        assert!(reg.get("alpha").is_none());
        assert_eq!(reg.get("gpu-prod"), Some(&res.new_config));

        // Valid rename of custom-socket machine preserves custom local_socket verbatim.
        let res_beta = reg
            .rename("beta", "beta-v2", Some(&paths))
            .expect("rename beta -> beta-v2");
        assert!(!res_beta.local_socket_changed);
        assert_eq!(res_beta.new_config.local_socket, custom_sock);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn compatibility_matrix_covers_exact_minor_binary_major_and_legacy_daemon() {
        let local = VersionInfo {
            protocol: "1.2.0".to_owned(),
            binary: "1.2.3".to_owned(),
        };

        // Exact match -> Compatible.
        let exact = evaluate_remote_compatibility(
            "gpu",
            "dev@gpu",
            &local,
            &status("1.2.0", "1.2.3", "1.2.3"),
        );
        assert_eq!(exact.status, CompatibilityStatus::Compatible);
        assert_eq!(exact.recommended_action, None);

        // Same protocol, different binary -> UpgradeRecommended.
        let bin_diff = evaluate_remote_compatibility(
            "gpu",
            "dev@gpu",
            &local,
            &status("1.2.0", "1.2.0", "1.2.0"),
        );
        assert_eq!(bin_diff.status, CompatibilityStatus::UpgradeRecommended);

        // Same protocol major, different minor -> UpgradeRecommended.
        let minor_diff = evaluate_remote_compatibility(
            "gpu",
            "dev@gpu",
            &local,
            &status("1.1.0", "1.1.0", "1.1.0"),
        );
        assert_eq!(minor_diff.status, CompatibilityStatus::UpgradeRecommended);

        // Different protocol major -> IncompatibleProtocol.
        let major_diff = evaluate_remote_compatibility(
            "gpu",
            "dev@gpu",
            &local,
            &status("2.0.0", "2.0.0", "2.0.0"),
        );
        assert_eq!(major_diff.status, CompatibilityStatus::IncompatibleProtocol);

        // Legacy daemon with empty binary_version falls back to server_version.
        let legacy_mismatch =
            evaluate_remote_compatibility("gpu", "dev@gpu", &local, &status("1.2.0", "1.0.0", ""));
        assert_eq!(
            legacy_mismatch.status,
            CompatibilityStatus::UpgradeRecommended
        );
        assert_eq!(
            legacy_mismatch.remote_binary_version.as_deref(),
            Some("1.0.0")
        );

        let legacy_exact = evaluate_remote_compatibility(
            "gpu",
            "dev@gpu",
            &local,
            &status("1.2.0", "1.2.3", "  "),
        );
        assert_eq!(legacy_exact.status, CompatibilityStatus::Compatible);
    }

    #[test]
    fn upgrade_plan_validation_and_dry_run_reject_unsafe_commands_and_host_key_change() {
        // Valid commands.
        assert_eq!(
            validate_upgrade_command("  wells server stop && wells server start  ").unwrap(),
            "wells server stop && wells server start"
        );
        assert_eq!(
            validate_upgrade_command("/usr/local/bin/upgrade-wells.sh --yes").unwrap(),
            "/usr/local/bin/upgrade-wells.sh --yes"
        );

        // Unsafe commands rejected.
        for bad in [
            "",
            "   ",
            "echo hi\nrm -rf /",
            "wells $(whoami)",
            "wells `id`",
            &"a".repeat(MAX_UPGRADE_CMD_LEN + 1),
        ] {
            assert!(
                validate_upgrade_command(bad).is_err(),
                "expected upgrade command {bad:?} to be rejected"
            );
        }

        let cfg = MachineConfig::new(
            "dev@gpu.internal",
            Some("gpu"),
            Some(2222),
            Some("/tmp/wells/daemon.sock"),
            PathBuf::from("/tmp/w-upg/m-gpu.sock"),
        )
        .unwrap();

        let local = VersionInfo {
            protocol: "0.1.0".to_owned(),
            binary: "0.2.0".to_owned(),
        };
        let outdated = evaluate_remote_compatibility(
            "gpu",
            "dev@gpu.internal",
            &local,
            &status("0.1.0", "0.1.0", "0.1.0"),
        );

        let plan = build_upgrade_plan(&cfg, &outdated, None, true, 15).expect("valid dry-run plan");
        assert!(plan.dry_run);
        assert_eq!(plan.remote_command, DEFAULT_REMOTE_UPGRADE_CMD);
        assert!(
            plan.ssh_args
                .contains(&"StrictHostKeyChecking=yes".to_owned())
        );
        assert!(
            !plan
                .ssh_args
                .iter()
                .any(|a| a.contains("StrictHostKeyChecking=no"))
        );
        assert!(plan.ssh_args.ends_with(&[
            "--".to_owned(),
            "dev@gpu.internal".to_owned(),
            DEFAULT_REMOTE_UPGRADE_CMD.to_owned(),
        ]));

        // Must refuse to plan upgrade when host key changed.
        let mut hk_report = outdated;
        hk_report.status = CompatibilityStatus::HostKeyChanged;
        assert!(build_upgrade_plan(&cfg, &hk_report, None, true, 15).is_err());
    }

    #[test]
    fn ssh_config_host_converts_to_machine_config_with_proxy_jump_and_identities() {
        let root = PathBuf::from(format!("/tmp/w-ssh2cfg-{}", std::process::id()));
        let paths = test_paths(&root);
        let entry = SshConfigHost {
            alias: "prod-gpu".to_owned(),
            host_name: Some("10.1.2.3".to_owned()),
            user: Some("ml".to_owned()),
            port: Some(2200),
            identity_files: vec!["~/.ssh/id_ml".to_owned(), "-unsafe-flag".to_owned()],
            proxy_jump: Some("bastion.corp".to_owned()),
            source_file: None,
        };

        let cfg = entry
            .to_machine_config(&paths, None, None, Some("/tmp/remote/d.sock"), None)
            .expect("convert ssh entry");
        assert_eq!(cfg.alias, "prod-gpu");
        assert_eq!(cfg.host, "ml@10.1.2.3");
        assert_eq!(cfg.port, Some(2200));
        assert_eq!(cfg.remote_socket, "/tmp/remote/d.sock");
        assert_eq!(
            cfg.extra_ssh_args,
            vec!["-J", "bastion.corp", "-i", "~/.ssh/id_ml"]
        );

        // Explicit overrides take precedence.
        let overridden = entry
            .to_machine_config(&paths, Some("gpu"), Some(2299), None, None)
            .expect("convert with overrides");
        assert_eq!(overridden.alias, "gpu");
        assert_eq!(overridden.port, Some(2299));
    }

    #[test]
    fn semver_version_output_and_fingerprint_helpers_handle_edge_cases() {
        assert_eq!(parse_semver_triple("0.1.0"), Some((0, 1, 0)));
        assert_eq!(parse_semver_triple("v2.3.4-rc1+build"), Some((2, 3, 4)));
        assert_eq!(parse_semver_triple("1.2"), None);
        assert_eq!(parse_semver_triple("1.2.3.4"), None);
        assert_eq!(parse_semver_triple("not-semver"), None);

        assert_eq!(
            parse_wells_version_output("wells 0.1.0\n").as_deref(),
            Some("0.1.0")
        );
        assert_eq!(
            parse_wells_version_output("wells-cli 0.2.1-beta").as_deref(),
            Some("0.2.1-beta")
        );
        assert_eq!(parse_wells_version_output("  \n  "), None);
        assert_eq!(parse_wells_version_output("weird line with spaces"), None);

        assert_eq!(
            extract_host_key_fingerprint("MD5:aa:bb:cc:dd:ee:ff.\n").as_deref(),
            Some("MD5:aa:bb:cc:dd:ee:ff")
        );
        assert_eq!(
            extract_host_key_fingerprint("Offending RSA key in /Users/a/.ssh/known_hosts:9\n")
                .as_deref(),
            Some("Offending RSA key in /Users/a/.ssh/known_hosts:9")
        );
        assert_eq!(extract_host_key_fingerprint("plain error"), None);

        assert!(wildcard_match("*.conf", "01-prod.conf"));
        assert!(!wildcard_match("*.conf", "01-prod.txt"));
        assert!(wildcard_match("host-?.cfg", "host-1.cfg"));
        assert!(!wildcard_match("host-?.cfg", "host-12.cfg"));
    }

    #[test]
    fn discover_ssh_hosts_respects_max_include_depth() {
        let root = PathBuf::from(format!("/tmp/w-sshdepth-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        // Build an include chain deeper than MAX_SSH_INCLUDE_DEPTH.
        let total = MAX_SSH_INCLUDE_DEPTH + 3;
        for i in 0..total {
            let file = root.join(format!("c{i}.conf"));
            let mut body = format!("Host box-{i}\n  HostName 10.0.0.{i}\n");
            if i + 1 < total {
                body.push_str(&format!("Include c{}.conf\n", i + 1));
            }
            fs::write(&file, body).unwrap();
        }

        let hosts = discover_ssh_hosts(&root.join("c0.conf")).expect("bounded depth ok");
        // Should include depth 0..=MAX_SSH_INCLUDE_DEPTH (MAX_SSH_INCLUDE_DEPTH + 1 entries),
        // stopping safely without error.
        assert_eq!(hosts.len(), MAX_SSH_INCLUDE_DEPTH + 1);
        assert_eq!(hosts.first().unwrap().alias, "box-0");
        assert_eq!(
            hosts.last().unwrap().alias,
            format!("box-{MAX_SSH_INCLUDE_DEPTH}")
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn build_ssh_exec_spec_never_disables_strict_host_key_checking() {
        let cfg = MachineConfig::new(
            "dev@gpu.internal",
            Some("gpu"),
            Some(2222),
            None,
            PathBuf::from("/tmp/w-spec/m-gpu.sock"),
        )
        .unwrap();

        let batch = build_ssh_exec_spec(&cfg, false, 7, &["true"]).unwrap();
        assert!(batch.args.contains(&"BatchMode=yes".to_owned()));
        assert!(batch.args.contains(&"StrictHostKeyChecking=yes".to_owned()));
        assert!(batch.args.contains(&"ConnectTimeout=7".to_owned()));
        assert!(batch.args.contains(&"-p".to_owned()));
        assert!(batch.args.contains(&"2222".to_owned()));
        assert!(
            !batch
                .args
                .iter()
                .any(|a| a.contains("StrictHostKeyChecking=no") || a.contains("UserKnownHostsFile"))
        );

        let interactive = build_ssh_exec_spec(&cfg, true, 5, &["true"]).unwrap();
        assert!(!interactive.args.contains(&"BatchMode=yes".to_owned()));
        assert!(
            !interactive
                .args
                .iter()
                .any(|a| a.contains("StrictHostKeyChecking=no") || a.contains("UserKnownHostsFile"))
        );
    }
}
