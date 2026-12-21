use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde_json::Value;

use super::{FetchEnv, FetchError};
use crate::jira::{ToolError, run_tool};
use crate::quota::decode_chain;

const KEYCHAIN_TIMEOUT: Duration = Duration::from_secs(10);
const SECRET_MAX_BYTES: usize = 64 * 1024;
const ITEM_NOT_FOUND: i32 = 44;
const CLAUDE_SERVICE: &str = "Claude Code-credentials";
const GEMINI_SERVICE: &str = "gemini";
const CURSOR_SERVICE: &str = "cursor-access-token";
const CURSOR_ACCOUNT: &str = "cursor-user";

pub trait CredentialStore: Send + Sync {
    fn generic_password(
        &self,
        service: &str,
        account: Option<&str>,
    ) -> Result<Option<String>, String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityKeychain {
    pub program: PathBuf,
}

impl Default for SecurityKeychain {
    fn default() -> Self {
        Self {
            program: PathBuf::from("/usr/bin/security"),
        }
    }
}

impl CredentialStore for SecurityKeychain {
    fn generic_password(
        &self,
        service: &str,
        account: Option<&str>,
    ) -> Result<Option<String>, String> {
        let mut command = Command::new(&self.program);
        command.args(["find-generic-password", "-s", service]);
        if let Some(account) = account {
            command.args(["-a", account]);
        }
        command.arg("-w");
        let out =
            run_tool(command, None, KEYCHAIN_TIMEOUT, SECRET_MAX_BYTES).map_err(
                |err| match err {
                    ToolError::NotFound => "the macOS security tool is missing".to_owned(),
                    ToolError::TimedOut(_) => "the Keychain did not answer".to_owned(),
                    ToolError::Failed(message) => message,
                },
            )?;
        if out.status.code() == Some(ITEM_NOT_FOUND) {
            return Ok(None);
        }
        if !out.status.success() {
            return Err("the Keychain refused access".to_owned());
        }
        let secret = out.stdout_text().trim().to_owned();
        Ok((!secret.is_empty()).then_some(secret))
    }
}

#[must_use]
pub fn bearer_from_json(raw: &str, path: &[&str]) -> Option<String> {
    let value: Value = serde_json::from_str(raw.trim()).ok()?;
    let token = path.iter().try_fold(&value, |v, key| v.get(*key))?;
    token
        .as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty() && !t.chars().any(char::is_control))
        .map(str::to_owned)
}

fn expired(raw: &str, path: &[&str], now: i64) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(raw.trim()) else {
        return false;
    };
    let at = path
        .iter()
        .try_fold(&value, |v, key| v.get(*key))
        .and_then(Value::as_f64);
    at.is_some_and(|ms| (ms / 1000.0) as i64 <= now)
}

fn read_small(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    (meta.is_file() && meta.len() <= SECRET_MAX_BYTES as u64)
        .then(|| std::fs::read_to_string(path).ok())
        .flatten()
}

fn keychain(env: &FetchEnv, service: &str, account: Option<&str>) -> Result<String, FetchError> {
    env.keychain
        .generic_password(service, account)
        .map_err(|m| FetchError::Failed(format!("Keychain: {m}")))?
        .ok_or(FetchError::NoCredentials)
}

fn token_from(
    raw: &str,
    token_path: &[&str],
    expiry_path: &[&str],
    now: i64,
) -> Result<String, FetchError> {
    if expired(raw, expiry_path, now) {
        return Err(FetchError::ReLogin);
    }
    bearer_from_json(raw, token_path).ok_or(FetchError::NoCredentials)
}

pub(super) fn claude_token(env: &FetchEnv, now: i64) -> Result<String, FetchError> {
    let token = ["claudeAiOauth", "accessToken"];
    let expiry = ["claudeAiOauth", "expiresAt"];
    if let Some(raw) = read_small(&env.home.join(".claude").join(".credentials.json")) {
        return token_from(&raw, &token, &expiry, now);
    }
    token_from(&keychain(env, CLAUDE_SERVICE, None)?, &token, &expiry, now)
}

pub(super) fn gemini_token(env: &FetchEnv, now: i64) -> Result<String, FetchError> {
    if let Some(raw) = read_small(&env.home.join(".gemini").join("oauth_creds.json")) {
        return token_from(&raw, &["access_token"], &["expiry_date"], now);
    }
    let raw = keychain(env, GEMINI_SERVICE, None)?;
    token_from(
        &raw,
        &["token", "accessToken"],
        &["token", "expiresAt"],
        now,
    )
    .or_else(|_| token_from(&raw, &["access_token"], &["expiry_date"], now))
}

pub(super) fn cursor_token(env: &FetchEnv) -> Result<String, FetchError> {
    let token = keychain(env, CURSOR_SERVICE, Some(CURSOR_ACCOUNT))?;
    let clean = token.trim();
    if clean.is_empty() || clean.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(FetchError::NoCredentials);
    }
    Ok(clean.to_owned())
}

#[must_use]
pub fn cursor_cookie(token: &str) -> Option<String> {
    let payload = decode_chain(token.split('.').nth(1)?)?;
    let value: Value = serde_json::from_str(&payload).ok()?;
    let sub = value.get("sub")?.as_str()?;
    let user = sub.rsplit('|').next().filter(|u| !u.is_empty())?;
    if !user
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return None;
    }
    Some(format!("WorkosCursorSessionToken={user}%3A%3A{token}"))
}
