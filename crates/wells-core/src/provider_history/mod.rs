//! Opt-in, read-only index of Claude Code and Codex session transcripts (F59, ADR-0043).

mod index;
mod merge;
mod parse;
mod preview;
mod redact;
mod scan;
mod time;

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use wells_protocol::AgentKind;

pub use index::{
    PROVIDER_HISTORY_FILE, PROVIDER_HISTORY_VERSION, ProviderHistoryIndex, SourceState,
    forget_index, index_path, load_index, save_index, set_source_enabled,
};
pub use merge::{
    FolderFilter, HistoryFilter, HistoryRow, RowKey, SourceFilter, WellsSide, filter_rows,
    merge_rows,
};
pub use parse::{Transcript, TranscriptMessage, parse_transcript};
pub use preview::{PREVIEW_LIMITS, Preview, PreviewLimits, load_preview};
pub use redact::{REDACTED, redact_secrets};
pub use scan::{
    HEAD_BYTES, MAX_FILES_PER_SOURCE, RescanReport, SourceScan, rescan_enabled, scan_dir_files,
    scan_source,
};
pub(crate) use time::{civil_from_days, days_from_civil};
pub use time::{format_utc_minutes, parse_rfc3339_ms};

pub const ENV_CLAUDE_HISTORY_DIR: &str = "WELLS_CLAUDE_HISTORY_DIR";
pub const ENV_CODEX_HISTORY_DIR: &str = "WELLS_CODEX_HISTORY_DIR";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Claude,
    Codex,
}

impl Provider {
    pub const ALL: [Self; 2] = [Self::Claude, Self::Codex];

    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
        }
    }

    #[must_use]
    pub fn agent_kind(self) -> AgentKind {
        match self {
            Self::Claude => AgentKind::Claude,
            Self::Codex => AgentKind::Codex,
        }
    }

    #[must_use]
    pub fn from_agent_kind(kind: &AgentKind) -> Option<Self> {
        match kind {
            AgentKind::Claude => Some(Self::Claude),
            AgentKind::Codex => Some(Self::Codex),
            _ => None,
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude-code" | "claude_code" => Ok(Self::Claude),
            "codex" => Ok(Self::Codex),
            other => Err(format!("unknown provider `{other}` (known: claude, codex)")),
        }
    }

    const fn env_var(self) -> &'static str {
        match self {
            Self::Claude => ENV_CLAUDE_HISTORY_DIR,
            Self::Codex => ENV_CODEX_HISTORY_DIR,
        }
    }

    fn default_root(self, home: &Path) -> PathBuf {
        match self {
            Self::Claude => home.join(".claude").join("projects"),
            Self::Codex => home.join(".codex").join("sessions"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryRoots {
    pub claude: PathBuf,
    pub codex: PathBuf,
}

impl HistoryRoots {
    #[must_use]
    pub fn from_env() -> Self {
        Self::resolve_with_env(|key| std::env::var(key).ok())
    }

    pub fn resolve_with_env(mut get_env: impl FnMut(&str) -> Option<String>) -> Self {
        let home = get_env("HOME")
            .filter(|h| !h.trim().is_empty())
            .map_or_else(|| PathBuf::from("/nonexistent"), PathBuf::from);
        let mut root = |provider: Provider| {
            get_env(provider.env_var())
                .filter(|v| !v.trim().is_empty())
                .map_or_else(|| provider.default_root(&home), PathBuf::from)
        };
        Self {
            claude: root(Provider::Claude),
            codex: root(Provider::Codex),
        }
    }

    #[must_use]
    pub fn under(dir: &Path) -> Self {
        Self {
            claude: dir.join("claude"),
            codex: dir.join("codex"),
        }
    }

    #[must_use]
    pub fn root(&self, provider: Provider) -> &Path {
        match provider {
            Provider::Claude => &self.claude,
            Provider::Codex => &self.codex,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ParseStatus {
    Ok,
    Partial { skipped_lines: u32 },
    Unrecognized,
    Unreadable { error: String },
}

impl ParseStatus {
    #[must_use]
    pub fn note(&self) -> Option<String> {
        match self {
            Self::Ok => None,
            Self::Partial { skipped_lines } => Some(format!(
                "{skipped_lines} line(s) in an unknown or damaged format were skipped."
            )),
            Self::Unrecognized => Some("This file is not in a format Wells recognizes.".to_owned()),
            Self::Unreadable { error } => Some(format!("Wells could not read this file: {error}")),
        }
    }
}

fn shell_quote(arg: &str) -> String {
    let plain = !arg.is_empty()
        && arg.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':' | '=' | '@' | '+')
        });
    if plain {
        arg.to_owned()
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

#[must_use]
pub fn resume_shell_line(cwd: Option<&str>, argv: &[String]) -> String {
    let command = argv
        .iter()
        .map(|a| shell_quote(a))
        .collect::<Vec<_>>()
        .join(" ");
    match cwd.filter(|c| !c.trim().is_empty()) {
        Some(cwd) => format!("cd {} && {command}", shell_quote(cwd)),
        None => command,
    }
}

#[must_use]
pub fn resume_argv(
    registry: &crate::adapters::AgentRegistry,
    kind: &AgentKind,
    id: &str,
) -> Option<Vec<String>> {
    let adapter = registry.get(kind)?;
    if adapter.resume_args.is_empty() || id.trim().is_empty() {
        return None;
    }
    Some(registry.build_resume_command_for(
        Some(kind),
        std::slice::from_ref(&adapter.cli_binary),
        Some(id.trim()),
    ))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedSession {
    pub provider: Provider,
    pub session_id: String,
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<u64>,
    pub last_activity_ms: u64,
    pub size: u64,
    pub mtime_ms: u64,
    pub format: String,
    pub status: ParseStatus,
}
