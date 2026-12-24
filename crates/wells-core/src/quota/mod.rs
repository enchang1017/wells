mod local;
mod parse;
mod parse_api;
mod resolve;
mod session_bind;
mod statusline;

pub mod fetch;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_api;
#[cfg(test)]
mod tests_local;
#[cfg(test)]
mod tests_session_bind;

use serde::{Deserialize, Serialize};
use wells_protocol::AgentKind;

pub use local::{
    LocalReader, LocalSources, TAIL_BYTES, installed_providers, local_utc_offset, read_tail,
};
pub use parse::{
    claude_capture_json, parse_antigravity_line, parse_antigravity_tail, parse_claude_capture,
    parse_claude_statusline, parse_codex_line, parse_codex_tail, parse_duration_text,
    parse_grok_line, parse_grok_tail, percent_from_ambiguous,
};
pub use parse_api::{
    parse_agy_usage, parse_claude_usage, parse_codex_rate_limits, parse_cursor_summary,
    parse_gemini_quota,
};
pub use resolve::{
    LOW_REMAINING_PERCENT, QuotaLevel, ResolvedQuota, ResolvedWindow, STALE_AFTER_SECS, format_age,
    format_countdown, resolve,
};
pub use session_bind::{
    CLAUDE_SESSION_MARKERS_DIR, marker_holds, save_marker, session_marker_path,
    statusline_session_id,
};
pub use statusline::{
    ENV_WELLS_QUOTA_STATUSLINE, StatuslineHook, UserStatusLine, capture_statusline,
    claude_capture_path, decode_chain, encode_chain, inject_settings_arg, resolve_user_statusline,
    statusline_settings_json,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaProvider {
    Claude,
    Codex,
    Antigravity,
    Gemini,
    Grok,
    Cursor,
}

impl QuotaProvider {
    pub const ALL: [Self; 6] = [
        Self::Claude,
        Self::Codex,
        Self::Antigravity,
        Self::Gemini,
        Self::Grok,
        Self::Cursor,
    ];

    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
            Self::Gemini => "gemini",
            Self::Grok => "grok",
            Self::Cursor => "cursor",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Antigravity => "Antigravity",
            Self::Gemini => "Gemini CLI",
            Self::Grok => "Grok",
            Self::Cursor => "Cursor",
        }
    }

    #[must_use]
    pub const fn agent_kind(self) -> AgentKind {
        match self {
            Self::Claude => AgentKind::Claude,
            Self::Codex => AgentKind::Codex,
            Self::Antigravity => AgentKind::Agy,
            Self::Gemini => AgentKind::Gemini,
            Self::Grok => AgentKind::Grok,
            Self::Cursor => AgentKind::Cursor,
        }
    }

    #[must_use]
    pub const fn binary(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Antigravity => "agy",
            Self::Gemini => "gemini",
            Self::Grok => "grok",
            Self::Cursor => "cursor-agent",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowKind {
    FiveHour,
    Weekly,
    Daily,
    BillingPeriod,
    Minutes(u32),
}

impl WindowKind {
    #[must_use]
    pub const fn from_minutes(minutes: u32) -> Self {
        match minutes {
            300 => Self::FiveHour,
            1440 => Self::Daily,
            10080 => Self::Weekly,
            other => Self::Minutes(other),
        }
    }

    #[must_use]
    pub fn label(self) -> String {
        match self {
            Self::FiveHour => "5h".to_owned(),
            Self::Weekly => "7d".to_owned(),
            Self::Daily => "Day".to_owned(),
            Self::BillingPeriod => "Period".to_owned(),
            Self::Minutes(m) if m >= 60 && m % 60 == 0 => format!("{}h", m / 60),
            Self::Minutes(m) => format!("{m}m"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct QuotaWindow {
    pub kind: WindowKind,
    pub used_percent: f64,
    pub resets_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaSource {
    Local,
    Api,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaSnapshot {
    pub provider: QuotaProvider,
    pub windows: Vec<QuotaWindow>,
    pub observed_at: i64,
    pub source: QuotaSource,
    pub plan: Option<String>,
}
