mod cli;
mod creds;
mod http;
mod providers;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{QuotaProvider, QuotaSnapshot, STALE_AFTER_SECS};

pub use cli::codex_rpc_lines;
pub use creds::{CredentialStore, SecurityKeychain, bearer_from_json, cursor_cookie};
pub use http::{HttpReply, HttpSpec, curl_config, send};
pub use providers::{claude_request, cursor_request, gemini_load_request, gemini_quota_request};

pub const MIN_FETCH_INTERVAL_SECS: i64 = 5 * 60;
pub const MAX_BACKOFF_SECS: i64 = 60 * 60;
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(15);

pub const FETCHABLE: [QuotaProvider; 5] = [
    QuotaProvider::Claude,
    QuotaProvider::Codex,
    QuotaProvider::Antigravity,
    QuotaProvider::Gemini,
    QuotaProvider::Cursor,
];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FetchSettings {
    #[serde(default)]
    pub enabled: BTreeSet<QuotaProvider>,
}

impl FetchSettings {
    #[must_use]
    pub fn is_enabled(&self, provider: QuotaProvider) -> bool {
        FETCHABLE.contains(&provider) && self.enabled.contains(&provider)
    }

    pub fn set(&mut self, provider: QuotaProvider, on: bool) {
        if on && FETCHABLE.contains(&provider) {
            self.enabled.insert(provider);
        } else {
            self.enabled.remove(&provider);
        }
    }

    #[must_use]
    pub fn any(&self) -> bool {
        FETCHABLE.iter().any(|p| self.is_enabled(*p))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Disclosure {
    pub credential: &'static str,
    pub contacts: &'static str,
}

#[must_use]
pub const fn disclosure(provider: QuotaProvider) -> Option<Disclosure> {
    let (credential, contacts) = match provider {
        QuotaProvider::Claude => (
            "Claude Code's login (Keychain item \"Claude Code-credentials\" or ~/.claude/.credentials.json)",
            "api.anthropic.com",
        ),
        QuotaProvider::Codex => (
            "Codex's own login, through the codex CLI (codex app-server)",
            "OpenAI, through the codex CLI",
        ),
        QuotaProvider::Antigravity => (
            "Antigravity's own login, through the agy CLI (agy usage)",
            "Google, through the agy CLI",
        ),
        QuotaProvider::Gemini => (
            "Gemini CLI's login (~/.gemini/oauth_creds.json or Keychain item \"gemini\")",
            "cloudcode-pa.googleapis.com",
        ),
        QuotaProvider::Cursor => (
            "Cursor Agent's login (Keychain item \"cursor-access-token\")",
            "cursor.com",
        ),
        QuotaProvider::Grok => return None,
    };
    Some(Disclosure {
        credential,
        contacts,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    ReLogin,
    RateLimited,
    NoCredentials,
    ToolMissing(String),
    Network(String),
    Failed(String),
}

impl FetchError {
    #[must_use]
    pub fn summary(&self) -> String {
        match self {
            Self::ReLogin => "Re-login in the CLI".to_owned(),
            Self::RateLimited => "Asked too often; waiting".to_owned(),
            Self::NoCredentials => "Not logged in to the CLI".to_owned(),
            Self::ToolMissing(tool) => format!("{tool} not found"),
            Self::Network(m) => format!("Network: {m}"),
            Self::Failed(m) => m.clone(),
        }
    }

    const fn backoff_floor(&self) -> i64 {
        match self {
            Self::ReLogin | Self::NoCredentials | Self::ToolMissing(_) => MAX_BACKOFF_SECS,
            _ => MIN_FETCH_INTERVAL_SECS,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FetchScheduler {
    next_at: BTreeMap<QuotaProvider, i64>,
    failures: BTreeMap<QuotaProvider, u32>,
}

impl FetchScheduler {
    #[must_use]
    pub fn is_due(&self, provider: QuotaProvider, now: i64) -> bool {
        self.next_at.get(&provider).is_none_or(|at| now >= *at)
    }

    pub fn record(&mut self, provider: QuotaProvider, now: i64, error: Option<&FetchError>) {
        let Some(error) = error else {
            self.failures.remove(&provider);
            self.next_at.insert(provider, now + MIN_FETCH_INTERVAL_SECS);
            return;
        };
        let failures = self.failures.entry(provider).or_insert(0);
        *failures = failures.saturating_add(1);
        let doubled = MIN_FETCH_INTERVAL_SECS.saturating_mul(1_i64 << (*failures).min(6));
        let delay = doubled.max(error.backoff_floor()).min(MAX_BACKOFF_SECS);
        self.next_at.insert(provider, now + delay);
    }
}

#[must_use]
pub fn due_providers(
    settings: &FetchSettings,
    scheduler: &FetchScheduler,
    local: &BTreeMap<QuotaProvider, QuotaSnapshot>,
    now: i64,
) -> Vec<QuotaProvider> {
    FETCHABLE
        .into_iter()
        .filter(|p| settings.is_enabled(*p))
        .filter(|p| {
            local
                .get(p)
                .is_none_or(|s| now - s.observed_at > STALE_AFTER_SECS)
        })
        .filter(|p| scheduler.is_due(*p, now))
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoints {
    pub claude_usage: String,
    pub gemini_base: String,
    pub cursor_usage: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            claude_usage: "https://api.anthropic.com/api/oauth/usage".to_owned(),
            gemini_base: "https://cloudcode-pa.googleapis.com".to_owned(),
            cursor_usage: "https://cursor.com/api/usage-summary".to_owned(),
        }
    }
}

#[derive(Clone)]
pub struct FetchEnv {
    pub home: PathBuf,
    pub search_path: Option<OsString>,
    pub curl: PathBuf,
    pub endpoints: Endpoints,
    pub keychain: Arc<dyn CredentialStore>,
    pub timeout: Duration,
}

impl FetchEnv {
    #[must_use]
    pub fn new(home: &Path, search_path: Option<OsString>) -> Self {
        Self {
            home: home.to_path_buf(),
            search_path,
            curl: PathBuf::from("/usr/bin/curl"),
            endpoints: Endpoints::default(),
            keychain: Arc::new(SecurityKeychain::default()),
            timeout: FETCH_TIMEOUT,
        }
    }

    #[must_use]
    pub fn find_binary(&self, name: &str) -> Option<PathBuf> {
        let paths = self.search_path.as_ref()?;
        std::env::split_paths(paths)
            .map(|dir| dir.join(name))
            .find(|p| p.is_file())
    }
}

pub fn fetch_provider(
    env: &FetchEnv,
    provider: QuotaProvider,
    now: i64,
) -> Result<QuotaSnapshot, FetchError> {
    match provider {
        QuotaProvider::Claude => providers::fetch_claude(env, now),
        QuotaProvider::Gemini => providers::fetch_gemini(env, now),
        QuotaProvider::Cursor => providers::fetch_cursor(env, now),
        QuotaProvider::Codex => cli::fetch_codex(env, now),
        QuotaProvider::Antigravity => cli::fetch_agy(env, now),
        QuotaProvider::Grok => Err(FetchError::Failed("Grok has no usage API".to_owned())),
    }
}

pub type FetchOutcome = (QuotaProvider, Result<QuotaSnapshot, FetchError>);

pub fn fetch_due(
    env: &FetchEnv,
    settings: &FetchSettings,
    scheduler: &mut FetchScheduler,
    local: &BTreeMap<QuotaProvider, QuotaSnapshot>,
    now: i64,
) -> Vec<FetchOutcome> {
    due_providers(settings, scheduler, local, now)
        .into_iter()
        .map(|provider| {
            let result = fetch_provider(env, provider, now);
            scheduler.record(provider, now, result.as_ref().err());
            (provider, result)
        })
        .collect()
}
