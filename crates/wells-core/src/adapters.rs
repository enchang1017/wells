//! Cross-vendor coding agent adapter registry, command auto-detection, resume command synthesis,
//! and stdout session-hash extraction (ADR-0010).

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use wells_protocol::AgentKind;

use crate::error::CoreError;
use crate::persist::SessionRecord;

/// Environment variable overriding the user agent adapter configuration file path.
pub const ENV_WELLS_AGENTS_CONFIG: &str = "WELLS_AGENTS_CONFIG";

/// File name under `~/.config/wells/` for user adapter overrides and custom agent definitions.
pub const AGENTS_CONFIG_FILE_NAME: &str = "agents.json";

/// Metadata and resume behavior for a coding agent vendor or runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentAdapter {
    /// Canonical agent kind identifier.
    pub kind: AgentKind,
    /// Human-friendly display name (e.g., `"Claude Code"`).
    pub display_name: String,
    /// Default CLI executable name used for launching/resuming.
    pub cli_binary: String,
    /// Single-cell Unicode/Nerd glyph used in TUI and CLI tables.
    pub icon_glyph: String,
    /// Stable icon asset key used by GPUI (`wells-app`).
    pub icon_key: String,
    /// Brand accent color as `#RRGGBB`.
    pub accent_hex: String,
    /// Argument template for native session resume; `{hash}` is replaced with `agent_session_hash`.
    /// Empty when native hash resume is unsupported (e.g., `shell`).
    #[serde(default)]
    pub resume_args: Vec<String>,
    /// Additional binary basenames matched during command auto-detection.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub detect_binaries: Vec<String>,
}

impl AgentAdapter {
    /// Returns `true` if `binary_basename` matches this adapter's `cli_binary` or `detect_binaries`.
    pub fn matches_binary(&self, binary_basename: &str) -> bool {
        let lower = binary_basename.to_ascii_lowercase();
        if self.cli_binary.eq_ignore_ascii_case(&lower) {
            return true;
        }
        self.detect_binaries
            .iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(&lower))
    }

    /// Formats the human-readable resume command template (e.g., `claude --resume {hash}`).
    pub fn resume_template_display(&self) -> String {
        if self.resume_args.is_empty() {
            return "-".to_owned();
        }
        let mut parts = Vec::with_capacity(1 + self.resume_args.len());
        parts.push(self.cli_binary.as_str());
        for arg in &self.resume_args {
            parts.push(arg.as_str());
        }
        parts.join(" ")
    }
}

/// Partial override or custom agent definition loaded from `~/.config/wells/agents.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentAdapterOverride {
    /// Target built-in or custom agent kind.
    pub kind: AgentKind,
    /// Optional display name override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// Optional CLI binary override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_binary: Option<String>,
    /// Optional TUI/CLI glyph override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_glyph: Option<String>,
    /// Optional GPUI icon key override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_key: Option<String>,
    /// Optional brand accent hex color override (`#RRGGBB`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent_hex: Option<String>,
    /// Optional resume argument template override (containing `{hash}`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_args: Option<Vec<String>>,
    /// Optional additional binary basenames matched during command auto-detection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detect_binaries: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum AgentsConfigFormat {
    List(Vec<AgentAdapterOverride>),
    WrappedAdapters { adapters: Vec<AgentAdapterOverride> },
    WrappedAgents { agents: Vec<AgentAdapterOverride> },
    Map(BTreeMap<String, PartialAgentFields>),
}

#[derive(Debug, Deserialize)]
struct PartialAgentFields {
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    cli_binary: Option<String>,
    #[serde(default)]
    icon_glyph: Option<String>,
    #[serde(default)]
    icon_key: Option<String>,
    #[serde(default)]
    accent_hex: Option<String>,
    #[serde(default)]
    resume_args: Option<Vec<String>>,
    #[serde(default)]
    detect_binaries: Option<Vec<String>>,
}

/// Registry of built-in and user-configured coding agent adapters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRegistry {
    adapters: Vec<AgentAdapter>,
}

impl Default for AgentRegistry {
    fn default() -> Self {
        Self::builtin()
    }
}

impl AgentRegistry {
    /// Constructs a registry containing all 8 built-in adapters (`agy`, `claude`, `codex`, `grok`,
    /// `gemini`, `cursor`, `opencode`, `shell`).
    pub fn builtin() -> Self {
        Self {
            adapters: vec![
                AgentAdapter {
                    kind: AgentKind::Agy,
                    display_name: "Antigravity".to_owned(),
                    cli_binary: "agy".to_owned(),
                    icon_glyph: "◈".to_owned(),
                    icon_key: "agy".to_owned(),
                    accent_hex: "#6366F1".to_owned(),
                    resume_args: vec!["--resume".to_owned(), "{hash}".to_owned()],
                    detect_binaries: vec!["agy".to_owned(), "antigravity".to_owned()],
                },
                AgentAdapter {
                    kind: AgentKind::Claude,
                    display_name: "Claude Code".to_owned(),
                    cli_binary: "claude".to_owned(),
                    icon_glyph: "✦".to_owned(),
                    icon_key: "claude".to_owned(),
                    accent_hex: "#D97757".to_owned(),
                    resume_args: vec!["--resume".to_owned(), "{hash}".to_owned()],
                    detect_binaries: vec!["claude".to_owned(), "claude-code".to_owned()],
                },
                AgentAdapter {
                    kind: AgentKind::Codex,
                    display_name: "Codex".to_owned(),
                    cli_binary: "codex".to_owned(),
                    icon_glyph: "⌘".to_owned(),
                    icon_key: "codex".to_owned(),
                    accent_hex: "#10A37F".to_owned(),
                    resume_args: vec!["resume".to_owned(), "{hash}".to_owned()],
                    detect_binaries: vec!["codex".to_owned()],
                },
                AgentAdapter {
                    kind: AgentKind::Grok,
                    display_name: "Grok".to_owned(),
                    cli_binary: "grok".to_owned(),
                    icon_glyph: "𝕏".to_owned(),
                    icon_key: "grok".to_owned(),
                    accent_hex: "#E5E7EB".to_owned(),
                    resume_args: vec!["--resume".to_owned(), "{hash}".to_owned()],
                    detect_binaries: vec!["grok".to_owned(), "grok-cli".to_owned()],
                },
                AgentAdapter {
                    kind: AgentKind::Gemini,
                    display_name: "Gemini CLI".to_owned(),
                    cli_binary: "gemini".to_owned(),
                    icon_glyph: "✧".to_owned(),
                    icon_key: "gemini".to_owned(),
                    accent_hex: "#4285F4".to_owned(),
                    resume_args: vec!["--resume".to_owned(), "{hash}".to_owned()],
                    detect_binaries: vec!["gemini".to_owned(), "gemini-cli".to_owned()],
                },
                AgentAdapter {
                    kind: AgentKind::Cursor,
                    display_name: "Cursor Agent".to_owned(),
                    cli_binary: "cursor-agent".to_owned(),
                    icon_glyph: "▸".to_owned(),
                    icon_key: "cursor".to_owned(),
                    accent_hex: "#38BDF8".to_owned(),
                    resume_args: vec!["--resume".to_owned(), "{hash}".to_owned()],
                    detect_binaries: vec!["cursor-agent".to_owned(), "cursor".to_owned()],
                },
                AgentAdapter {
                    kind: AgentKind::Opencode,
                    display_name: "OpenCode".to_owned(),
                    cli_binary: "opencode".to_owned(),
                    icon_glyph: "⬡".to_owned(),
                    icon_key: "opencode".to_owned(),
                    accent_hex: "#A855F7".to_owned(),
                    resume_args: vec!["--session".to_owned(), "{hash}".to_owned()],
                    detect_binaries: vec!["opencode".to_owned()],
                },
                AgentAdapter {
                    kind: AgentKind::Shell,
                    display_name: "Shell".to_owned(),
                    cli_binary: "zsh".to_owned(),
                    icon_glyph: "$".to_owned(),
                    icon_key: "shell".to_owned(),
                    accent_hex: "#94A3B8".to_owned(),
                    resume_args: Vec::new(),
                    detect_binaries: vec![
                        "sh".to_owned(),
                        "bash".to_owned(),
                        "zsh".to_owned(),
                        "fish".to_owned(),
                        "dash".to_owned(),
                        "ksh".to_owned(),
                        "tcsh".to_owned(),
                        "csh".to_owned(),
                        "nu".to_owned(),
                        "nushell".to_owned(),
                        "pwsh".to_owned(),
                    ],
                },
            ],
        }
    }

    /// Loads built-in adapters merged with user overrides from `WELLS_AGENTS_CONFIG` (if set) or
    /// `~/.config/wells/agents.json`. Missing files return built-ins; unreadable/malformed files
    /// log a warning to stderr and fall back to built-ins.
    pub fn load_default() -> Self {
        let Some(path) = default_agents_config_path() else {
            return Self::builtin();
        };
        match Self::load_from_path(&path) {
            Ok(registry) => registry,
            Err(err) => {
                eprintln!(
                    "warning: failed to load agent adapter overrides from {}: {err}",
                    path.display()
                );
                Self::builtin()
            }
        }
    }

    /// Loads built-in adapters merged with overrides from `path`. If `path` does not exist,
    /// returns [`Self::builtin()`].
    pub fn load_from_path(path: &Path) -> Result<Self, CoreError> {
        let raw = match fs::read_to_string(path) {
            Ok(content) => content,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Self::builtin()),
            Err(err) => return Err(err.into()),
        };

        let overrides = parse_overrides_json(&raw)?;
        let mut registry = Self::builtin();
        registry.apply_overrides(overrides);
        Ok(registry)
    }

    /// Applies user overrides onto matching built-in adapters or registers new custom adapters.
    pub fn apply_overrides(&mut self, overrides: Vec<AgentAdapterOverride>) {
        for item in overrides {
            if let Some(existing) = self.adapters.iter_mut().find(|a| a.kind == item.kind) {
                if let Some(display_name) = item.display_name {
                    existing.display_name = display_name;
                }
                if let Some(cli_binary) = item.cli_binary {
                    existing.cli_binary = cli_binary;
                }
                if let Some(icon_glyph) = item.icon_glyph {
                    existing.icon_glyph = icon_glyph;
                }
                if let Some(icon_key) = item.icon_key {
                    existing.icon_key = icon_key;
                }
                if let Some(accent_hex) = item.accent_hex {
                    existing.accent_hex = accent_hex;
                }
                if let Some(resume_args) = item.resume_args {
                    existing.resume_args = resume_args;
                }
                if let Some(detect_binaries) = item.detect_binaries {
                    existing.detect_binaries = detect_binaries;
                }
            } else {
                let kind_str = item.kind.as_str().to_owned();
                let cli_binary = item.cli_binary.unwrap_or_else(|| kind_str.clone());
                let detect_binaries = item
                    .detect_binaries
                    .unwrap_or_else(|| vec![cli_binary.clone()]);
                self.adapters.push(AgentAdapter {
                    kind: item.kind,
                    display_name: item.display_name.unwrap_or_else(|| kind_str.clone()),
                    cli_binary,
                    icon_glyph: item.icon_glyph.unwrap_or_else(|| "●".to_owned()),
                    icon_key: item.icon_key.unwrap_or_else(|| kind_str.clone()),
                    accent_hex: item.accent_hex.unwrap_or_else(|| "#64748B".to_owned()),
                    resume_args: item.resume_args.unwrap_or_default(),
                    detect_binaries,
                });
            }
        }
    }

    /// Returns all registered adapters in deterministic order.
    pub fn list(&self) -> &[AgentAdapter] {
        &self.adapters
    }

    /// Looks up an adapter by its [`AgentKind`].
    pub fn get(&self, kind: &AgentKind) -> Option<&AgentAdapter> {
        self.adapters.iter().find(|adapter| &adapter.kind == kind)
    }

    /// Auto-detects the [`AgentKind`] for a command vector by inspecting the effective command
    /// binary basename (skipping `env` wrappers and leading login-shell `-`).
    pub fn detect_from_command(&self, cmd: &[String]) -> AgentKind {
        let Some(binary) = effective_command_binary(cmd) else {
            return AgentKind::Shell;
        };

        // Check non-shell adapters first so a custom override takes precedence over generic shell.
        if let Some(adapter) = self
            .adapters
            .iter()
            .filter(|a| a.kind != AgentKind::Shell)
            .find(|a| a.matches_binary(binary))
        {
            return adapter.kind.clone();
        }

        // Check npm/npx scoped package invocations like `npx @anthropic-ai/claude-code`.
        if let Some(wrapped) = detect_package_runner_agent(cmd) {
            return wrapped;
        }

        AgentKind::Shell
    }

    /// Synthesizes the native resume command for `(kind, command, agent_session_hash)`.
    ///
    /// When `agent_session_hash` is present and the resolved adapter defines `resume_args`,
    /// replaces `{hash}` in the template and returns `[cli_binary, ...resume_args]`. Otherwise
    /// falls back to re-running `command`.
    pub fn build_resume_command_for(
        &self,
        kind: Option<&AgentKind>,
        command: &[String],
        agent_session_hash: Option<&str>,
    ) -> Vec<String> {
        let Some(hash) = agent_session_hash.map(str::trim).filter(|h| !h.is_empty()) else {
            return command.to_vec();
        };

        let resolved_kind = kind
            .cloned()
            .unwrap_or_else(|| self.detect_from_command(command));

        let Some(adapter) = self.get(&resolved_kind) else {
            return command.to_vec();
        };
        if adapter.resume_args.is_empty() {
            return command.to_vec();
        }

        let binary = command
            .first()
            .filter(|first| {
                first.contains('/')
                    && Path::new(first.as_str())
                        .file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| adapter.matches_binary(name))
            })
            .unwrap_or(&adapter.cli_binary);
        let mut out = Vec::with_capacity(1 + adapter.resume_args.len());
        out.push(binary.clone());
        for arg in &adapter.resume_args {
            out.push(arg.replace("{hash}", hash));
        }
        out
    }

    /// Synthesizes the native resume command for a persisted [`SessionRecord`].
    pub fn build_resume_command(&self, record: &SessionRecord) -> Vec<String> {
        self.build_resume_command_for(
            record.meta.agent_kind.as_ref(),
            &record.command,
            record.meta.agent_session_hash.as_deref(),
        )
    }
}

/// Resolves the default user agent adapter config path (`WELLS_AGENTS_CONFIG` env var or
/// `~/.config/wells/agents.json`).
pub fn default_agents_config_path() -> Option<PathBuf> {
    if let Ok(raw) = env::var(ENV_WELLS_AGENTS_CONFIG) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let home = env::var_os("HOME")?;
    Some(
        PathBuf::from(home)
            .join(".config")
            .join("wells")
            .join(AGENTS_CONFIG_FILE_NAME),
    )
}

/// Auto-detects the [`AgentKind`] for `cmd` using the built-in adapter table.
pub fn detect_from_command(cmd: &[String]) -> AgentKind {
    AgentRegistry::builtin().detect_from_command(cmd)
}

fn parse_overrides_json(raw: &str) -> Result<Vec<AgentAdapterOverride>, CoreError> {
    let parsed: AgentsConfigFormat = serde_json::from_str(raw).map_err(|err| {
        CoreError::Io(std::io::Error::new(
            ErrorKind::InvalidData,
            format!("invalid agents config JSON: {err}"),
        ))
    })?;

    let overrides = match parsed {
        AgentsConfigFormat::List(items)
        | AgentsConfigFormat::WrappedAdapters { adapters: items }
        | AgentsConfigFormat::WrappedAgents { agents: items } => items,
        AgentsConfigFormat::Map(entries) => {
            let mut list = Vec::with_capacity(entries.len());
            for (raw_kind, fields) in entries {
                let kind: AgentKind = raw_kind.parse().map_err(|err| {
                    CoreError::Io(std::io::Error::new(
                        ErrorKind::InvalidData,
                        format!("invalid agent kind key in agents config: {err}"),
                    ))
                })?;
                list.push(AgentAdapterOverride {
                    kind,
                    display_name: fields.display_name,
                    cli_binary: fields.cli_binary,
                    icon_glyph: fields.icon_glyph,
                    icon_key: fields.icon_key,
                    accent_hex: fields.accent_hex,
                    resume_args: fields.resume_args,
                    detect_binaries: fields.detect_binaries,
                });
            }
            list
        }
    };
    Ok(overrides)
}

fn effective_command_binary(cmd: &[String]) -> Option<&str> {
    let mut idx = 0usize;
    while idx < cmd.len() {
        let token = cmd[idx].trim();
        if token.is_empty() {
            idx += 1;
            continue;
        }
        let base = basename_of(token);
        if base == "env" {
            idx += 1;
            while idx < cmd.len() {
                let next = cmd[idx].trim();
                if next.starts_with('-') || next.contains('=') {
                    idx += 1;
                } else {
                    break;
                }
            }
            continue;
        }
        return Some(base.strip_prefix('-').unwrap_or(base));
    }
    None
}

fn detect_package_runner_agent(cmd: &[String]) -> Option<AgentKind> {
    let first = basename_of(cmd.first()?.trim());
    if !matches!(first, "npx" | "bunx" | "pnpx" | "uvx") {
        return None;
    }
    for arg in &cmd[1..] {
        let trimmed = arg.trim();
        if trimmed.is_empty() || trimmed.starts_with('-') {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("claude") {
            return Some(AgentKind::Claude);
        }
        if lower.contains("codex") {
            return Some(AgentKind::Codex);
        }
        if lower.contains("gemini") {
            return Some(AgentKind::Gemini);
        }
        if lower.contains("opencode") {
            return Some(AgentKind::Opencode);
        }
        if lower.contains("grok") {
            return Some(AgentKind::Grok);
        }
        if lower.contains("cursor-agent") {
            return Some(AgentKind::Cursor);
        }
        if lower == "agy" || lower.contains("antigravity") {
            return Some(AgentKind::Agy);
        }
        break;
    }
    None
}

fn basename_of(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(path)
}

/// Extracts a vendor-native session/conversation hash from a single PTY output line.
///
/// Strips ANSI escape sequences before matching common CLI resume hints (`claude --resume <id>`,
/// `codex resume <id>`, `agy --resume <id>`, `gemini --resume <id>`, `grok --resume <id>`,
/// `cursor-agent --resume <id>`, `opencode --session <id>`) and labeled session identifiers
/// (`Session ID: <id>`, `Conversation ID: <id>`, `Thread ID: <id>`).
///
/// Pure and non-panicking on arbitrary UTF-8 input.
pub fn extract_session_hash_from_line(kind: Option<&AgentKind>, line: &str) -> Option<String> {
    let clean = strip_ansi_sequences(line);
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();

    // 1. Prioritize vendor-specific CLI resume hint when `kind` is known.
    if let Some(agent_kind) = kind {
        let vendor_patterns: &[&str] = match agent_kind {
            AgentKind::Agy => &["agy --resume ", "antigravity --resume "],
            AgentKind::Claude => &["claude --resume ", "claude -r "],
            AgentKind::Codex => &["codex resume "],
            AgentKind::Grok => &["grok --resume "],
            AgentKind::Gemini => &["gemini --resume ", "gemini -r "],
            AgentKind::Cursor => &["cursor-agent --resume ", "cursor --resume "],
            AgentKind::Opencode => &["opencode --session ", "opencode -s "],
            AgentKind::Shell | AgentKind::Custom(_) => &[],
        };
        if let Some(found) = match_any_prefix_token(trimmed, &lower, vendor_patterns) {
            return Some(found);
        }
    }

    // 2. General CLI resume command hints emitted in agent footers/banners.
    const CLI_HINTS: &[&str] = &[
        "claude --resume ",
        "claude -r ",
        "codex resume ",
        "agy --resume ",
        "antigravity --resume ",
        "gemini --resume ",
        "gemini -r ",
        "grok --resume ",
        "cursor-agent --resume ",
        "cursor --resume ",
        "opencode --session ",
        "opencode -s ",
    ];
    if let Some(found) = match_any_prefix_token(trimmed, &lower, CLI_HINTS) {
        return Some(found);
    }

    // 3. Labeled ID lines (`Session ID: <id>`, `Conversation ID: <id>`, `Thread ID: <id>`).
    const LABEL_PREFIXES: &[&str] = &[
        "session id:",
        "session_id:",
        "session-id:",
        "session_id=",
        "session-id=",
        "conversation id:",
        "conversation_id:",
        "conversation-id:",
        "conversation_id=",
        "conversation-id=",
        "thread id:",
        "thread_id:",
        "thread-id:",
        "thread_id=",
        "thread-id=",
        "resume session:",
        "resuming session ",
    ];
    match_any_prefix_token(trimmed, &lower, LABEL_PREFIXES)
}

fn match_any_prefix_token(original: &str, lower: &str, patterns: &[&str]) -> Option<String> {
    for pattern in patterns {
        let mut search_from = 0usize;
        while let Some(rel) = lower[search_from..].find(pattern) {
            let match_start = search_from + rel;
            // Ensure pattern starts on a token boundary (start of line or non-alphanumeric char).
            let boundary_ok = match_start == 0
                || !lower[..match_start]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_ascii_alphanumeric());
            let after_idx = match_start + pattern.len();
            if boundary_ok && original.is_char_boundary(after_idx) {
                let tail = &original[after_idx..];
                if let Some(candidate) = extract_first_valid_hash_token(tail) {
                    return Some(candidate);
                }
            }
            search_from = match_start + pattern.len();
            if search_from >= lower.len() {
                break;
            }
        }
    }
    None
}

fn extract_first_valid_hash_token(tail: &str) -> Option<String> {
    let trimmed = tail.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    let raw_token = trimmed.split_whitespace().next()?;
    let stripped = raw_token
        .trim_start_matches(['`', '"', '\'', '(', '[', '{'])
        .trim_end_matches(['`', '"', '\'', ')', ']', '}', ',', '.', ';', ':']);
    if is_valid_session_hash(stripped) {
        Some(stripped.to_owned())
    } else {
        None
    }
}

/// Validates that `token` looks like a real vendor session/conversation identifier rather than
/// ordinary English prose or shell placeholders.
pub fn is_valid_session_hash(token: &str) -> bool {
    const MIN_LEN: usize = 6;
    const MAX_LEN: usize = 128;
    const STOPWORDS: &[&str] = &[
        "none",
        "null",
        "true",
        "false",
        "unknown",
        "pending",
        "undefined",
        "missing",
        "invalid",
        "error",
        "default",
        "example",
        "session",
        "conversation",
        "thread",
        "resume",
        "disabled",
        "active",
        "starting",
    ];

    if token.len() < MIN_LEN || token.len() > MAX_LEN {
        return false;
    }
    if token.starts_with('-') || token.ends_with('-') {
        return false;
    }
    if !token
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return false;
    }
    if !token.bytes().any(|b| b.is_ascii_alphanumeric()) {
        return false;
    }
    let lower = token.to_ascii_lowercase();
    if STOPWORDS.contains(&lower.as_str()) {
        return false;
    }
    // Require at least one digit OR an explicit identifier separator (`-` / `_`) so plain
    // English words like `established` or `completed` in logs never trigger false positives.
    let has_digit = token.bytes().any(|b| b.is_ascii_digit());
    let has_sep = token.bytes().any(|b| b == b'-' || b == b'_');
    has_digit || has_sep
}

/// Strips ANSI CSI (`ESC [ ... final`) and OSC (`ESC ] ... BEL/ST`) escape sequences cleanly.
fn strip_ansi_sequences(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'[' => {
                    // CSI: ESC [ params intermediate final (0x40..=0x7E)
                    i += 2;
                    while i < bytes.len() {
                        let b = bytes[i];
                        i += 1;
                        if (0x40..=0x7e).contains(&b) {
                            break;
                        }
                    }
                    continue;
                }
                b']' => {
                    // OSC: ESC ] ... (BEL or ESC \)
                    i += 2;
                    while i < bytes.len() {
                        if bytes[i] == 0x07 {
                            i += 1;
                            break;
                        }
                        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                    continue;
                }
                _ => {
                    i += 2;
                    continue;
                }
            }
        }
        // Safe char decoding from current byte index.
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::statefile::test_support::TempDir;
    use wells_protocol::{
        AgentState, AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, ProcessState, SessionId, SessionInfo,
        SessionMeta,
    };

    fn vec_s(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn builtin_registry_contains_all_8_adapters_with_expected_resume_commands() {
        let reg = AgentRegistry::builtin();
        assert_eq!(reg.list().len(), 8);

        let hash = "550e8400-e29b-41d4-a716-446655440000";
        let cases = [
            (
                AgentKind::Agy,
                vec_s(&["agy"]),
                vec_s(&["agy", "--resume", hash]),
            ),
            (
                AgentKind::Claude,
                vec_s(&["claude"]),
                vec_s(&["claude", "--resume", hash]),
            ),
            (
                AgentKind::Codex,
                vec_s(&["codex"]),
                vec_s(&["codex", "resume", hash]),
            ),
            (
                AgentKind::Grok,
                vec_s(&["grok"]),
                vec_s(&["grok", "--resume", hash]),
            ),
            (
                AgentKind::Gemini,
                vec_s(&["gemini"]),
                vec_s(&["gemini", "--resume", hash]),
            ),
            (
                AgentKind::Cursor,
                vec_s(&["cursor-agent"]),
                vec_s(&["cursor-agent", "--resume", hash]),
            ),
            (
                AgentKind::Opencode,
                vec_s(&["opencode"]),
                vec_s(&["opencode", "--session", hash]),
            ),
            (
                AgentKind::Shell,
                vec_s(&["/bin/zsh", "-l"]),
                vec_s(&["/bin/zsh", "-l"]),
            ),
        ];

        for (kind, cmd, expected_resume) in cases {
            let adapter = reg.get(&kind).expect("built-in adapter must exist");
            assert!(!adapter.display_name.is_empty());
            assert!(!adapter.icon_glyph.is_empty());
            assert!(!adapter.icon_key.is_empty());
            assert!(adapter.accent_hex.starts_with('#'));

            let built = reg.build_resume_command_for(Some(&kind), &cmd, Some(hash));
            assert_eq!(built, expected_resume, "kind={kind}");

            // Without hash, always falls back to original command.
            let fallback = reg.build_resume_command_for(Some(&kind), &cmd, None);
            assert_eq!(fallback, cmd, "fallback kind={kind}");
        }
    }

    #[test]
    fn command_auto_detection_handles_paths_env_wrappers_and_package_runners() {
        let reg = AgentRegistry::builtin();

        let cases = [
            (vec_s(&["agy", "--chat"]), AgentKind::Agy),
            (
                vec_s(&["/usr/local/bin/claude", "--print"]),
                AgentKind::Claude,
            ),
            (vec_s(&["/opt/homebrew/bin/codex"]), AgentKind::Codex),
            (vec_s(&["grok", "ask"]), AgentKind::Grok),
            (vec_s(&["gemini"]), AgentKind::Gemini),
            (vec_s(&["cursor-agent", "--headless"]), AgentKind::Cursor),
            (vec_s(&["opencode"]), AgentKind::Opencode),
            (vec_s(&["/bin/zsh", "-l"]), AgentKind::Shell),
            (vec_s(&["-zsh"]), AgentKind::Shell),
            (vec_s(&["/bin/sh", "-c", "sleep 5"]), AgentKind::Shell),
            (
                vec_s(&["/usr/bin/env", "FOO=1", "claude", "--print"]),
                AgentKind::Claude,
            ),
            (
                vec_s(&["npx", "-y", "@anthropic-ai/claude-code"]),
                AgentKind::Claude,
            ),
            (vec_s(&["python3", "train.py"]), AgentKind::Shell),
            (vec![], AgentKind::Shell),
        ];

        for (cmd, expected) in cases {
            assert_eq!(reg.detect_from_command(&cmd), expected, "cmd={cmd:?}");
        }
    }

    #[test]
    fn custom_agents_json_overrides_builtin_and_registers_custom_kind() {
        let tmp = TempDir::new("adapters-cfg");
        let cfg_path = tmp.path().join("agents.json");

        let json = serde_json::json!({
            "adapters": [
                {
                    "kind": "claude",
                    "cli_binary": "/opt/bin/claude-nightly",
                    "resume_args": ["--continue-session", "{hash}"]
                },
                {
                    "kind": "aider",
                    "display_name": "Aider",
                    "cli_binary": "aider",
                    "icon_glyph": "⚡",
                    "icon_key": "aider",
                    "accent_hex": "#F59E0B",
                    "resume_args": ["--restore-chat-history", "{hash}"]
                }
            ]
        });
        fs::write(&cfg_path, serde_json::to_string_pretty(&json).unwrap()).expect("write cfg");

        let reg = AgentRegistry::load_from_path(&cfg_path).expect("load overrides");
        assert_eq!(reg.list().len(), 9);

        let claude_cmd = reg.build_resume_command_for(
            Some(&AgentKind::Claude),
            &vec_s(&["claude"]),
            Some("sess_123456"),
        );
        assert_eq!(
            claude_cmd,
            vec_s(&[
                "/opt/bin/claude-nightly",
                "--continue-session",
                "sess_123456"
            ])
        );

        assert_eq!(
            reg.detect_from_command(&vec_s(&["/usr/local/bin/aider", "--yes"])),
            AgentKind::Custom("aider".to_owned())
        );

        let aider_cmd = reg.build_resume_command_for(
            Some(&AgentKind::Custom("aider".to_owned())),
            &vec_s(&["aider"]),
            Some("chat_998877"),
        );
        assert_eq!(
            aider_cmd,
            vec_s(&["aider", "--restore-chat-history", "chat_998877"])
        );

        // Missing file silently returns built-ins.
        let default_reg =
            AgentRegistry::load_from_path(&tmp.path().join("nonexistent.json")).expect("missing");
        assert_eq!(default_reg.list().len(), 8);
    }

    #[test]
    fn map_format_agents_json_is_also_supported() {
        let tmp = TempDir::new("adapters-map");
        let cfg_path = tmp.path().join("agents.json");
        let json = serde_json::json!({
            "codex": {
                "resume_args": ["--thread", "{hash}"]
            }
        });
        fs::write(&cfg_path, serde_json::to_string_pretty(&json).unwrap()).expect("write cfg");
        let reg = AgentRegistry::load_from_path(&cfg_path).expect("load map format");
        assert_eq!(
            reg.build_resume_command_for(
                Some(&AgentKind::Codex),
                &vec_s(&["codex"]),
                Some("thr_012345")
            ),
            vec_s(&["codex", "--thread", "thr_012345"])
        );
    }

    #[test]
    fn build_resume_command_from_session_record() {
        let reg = AgentRegistry::builtin();
        let info = SessionInfo {
            id: SessionId::new("a1b2c3d4"),
            address: Some("t1".into()),
            name: Some("dev".into()),
            labels: std::collections::BTreeMap::new(),
            command: vec_s(&["claude", "--print"]),
            cwd: "/tmp".into(),
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            created_at_ms: 10,
            process: ProcessState::Running { pid: 1 },
            status: AgentStatus {
                state: AgentState::Idle,
                app: None,
                message: None,
                updated_at_ms: 10,
                attention: None,
            },
            meta: SessionMeta {
                agent_kind: Some(AgentKind::Claude),
                agent_session_hash: Some("sess_99aabb".into()),
                ..SessionMeta::default()
            },
        };
        let record = SessionRecord::from_spawn(&info, 10);
        assert_eq!(
            reg.build_resume_command(&record),
            vec_s(&["claude", "--resume", "sess_99aabb"])
        );
    }

    #[test]
    fn extracts_session_hashes_from_various_agent_outputs_and_rejects_noise() {
        let positive_cases = [
            (
                Some(AgentKind::Claude),
                "Session ID: 550e8400-e29b-41d4-a716-446655440000",
                "550e8400-e29b-41d4-a716-446655440000",
            ),
            (
                Some(AgentKind::Claude),
                "To continue this conversation, run: `claude --resume sess_01HZX99K`.",
                "sess_01HZX99K",
            ),
            (
                Some(AgentKind::Codex),
                "Resume with: codex resume 0194f1a2-7b3c-7def-8000-123456789abc",
                "0194f1a2-7b3c-7def-8000-123456789abc",
            ),
            (
                Some(AgentKind::Agy),
                "\x1b[1;35mConversation ID:\x1b[0m d7fb9e89-4480-4613-9a65-53e9f183dccc",
                "d7fb9e89-4480-4613-9a65-53e9f183dccc",
            ),
            (
                Some(AgentKind::Agy),
                "Next time run agy --resume conv_abc12345",
                "conv_abc12345",
            ),
            (
                Some(AgentKind::Gemini),
                "gemini --resume gem-session-42",
                "gem-session-42",
            ),
            (
                Some(AgentKind::Grok),
                "grok --resume grok_987654321",
                "grok_987654321",
            ),
            (
                Some(AgentKind::Opencode),
                "opencode --session oc_sess_9911",
                "oc_sess_9911",
            ),
            (
                Some(AgentKind::Cursor),
                "cursor-agent --resume cur-abcdef01",
                "cur-abcdef01",
            ),
            (None, "INFO thread_id=thr_88aabbcc started", "thr_88aabbcc"),
            (
                None,
                "\x1b]0;title\x07\x1b[32mSession ID:\x1b[0m \"abc12345\";",
                "abc12345",
            ),
        ];

        for (kind, line, expected) in positive_cases {
            assert_eq!(
                extract_session_hash_from_line(kind.as_ref(), line).as_deref(),
                Some(expected),
                "line={line:?}"
            );
        }

        let negative_cases = [
            "",
            "   ",
            "Session ID: not found",
            "Session ID: none",
            "Session ID: unknown",
            "Session ID: <hash>",
            "Session ID: abc",              // too short (< 6)
            "Session ID: established",      // plain English word without digits or separator
            "claude --resume --help",       // starts with '-'
            "Conversation ID: /etc/passwd", // invalid chars
            "Just a normal log line without any id",
            "日本語のテキスト 🚀",
        ];

        for line in negative_cases {
            assert_eq!(
                extract_session_hash_from_line(None, line),
                None,
                "expected None for noisy line={line:?}"
            );
        }
    }
}
