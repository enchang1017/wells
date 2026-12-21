use serde_json::{Value, json};

use super::creds::{claude_token, cursor_token, gemini_token};
use super::http::{HttpSpec, checked, send};
use super::{FetchEnv, FetchError, cursor_cookie};
use crate::quota::{QuotaSnapshot, parse_claude_usage, parse_cursor_summary, parse_gemini_quota};

const CLAUDE_BETA: &str = "oauth-2025-04-20";

fn header(name: &str, value: impl Into<String>) -> (String, String) {
    (name.to_owned(), value.into())
}

#[must_use]
pub fn claude_request(url: &str, token: &str) -> HttpSpec {
    HttpSpec {
        method: "GET",
        url: url.to_owned(),
        headers: vec![
            header("Authorization", format!("Bearer {token}")),
            header("anthropic-beta", CLAUDE_BETA),
            header("Accept", "application/json"),
        ],
        body: None,
    }
}

fn gemini_post(url: String, token: &str, body: &Value) -> HttpSpec {
    HttpSpec {
        method: "POST",
        url,
        headers: vec![
            header("Authorization", format!("Bearer {token}")),
            header("Content-Type", "application/json"),
            header("Accept", "application/json"),
        ],
        body: Some(body.to_string()),
    }
}

#[must_use]
pub fn gemini_load_request(base: &str, token: &str) -> HttpSpec {
    let body = json!({
        "metadata": {
            "ideType": "IDE_UNSPECIFIED",
            "platform": "PLATFORM_UNSPECIFIED",
            "pluginType": "GEMINI"
        }
    });
    gemini_post(
        format!("{}/v1internal:loadCodeAssist", base.trim_end_matches('/')),
        token,
        &body,
    )
}

#[must_use]
pub fn gemini_quota_request(base: &str, token: &str, project: Option<&str>) -> HttpSpec {
    let body = project.map_or_else(|| json!({}), |p| json!({ "project": p }));
    gemini_post(
        format!(
            "{}/v1internal:retrieveUserQuota",
            base.trim_end_matches('/')
        ),
        token,
        &body,
    )
}

#[must_use]
pub fn cursor_request(url: &str, token: &str) -> HttpSpec {
    let mut headers = vec![
        header("Authorization", format!("Bearer {token}")),
        header("Accept", "application/json"),
    ];
    if let Some(cookie) = cursor_cookie(token) {
        headers.push(header("Cookie", cookie));
    }
    HttpSpec {
        method: "GET",
        url: url.to_owned(),
        headers,
        body: None,
    }
}

fn unreadable() -> FetchError {
    FetchError::Failed("The usage reply was not understood".to_owned())
}

pub(super) fn fetch_claude(env: &FetchEnv, now: i64) -> Result<QuotaSnapshot, FetchError> {
    let token = claude_token(env, now)?;
    let spec = claude_request(&env.endpoints.claude_usage, &token);
    let body = checked(send(&env.curl, &spec, env.timeout)?)?;
    parse_claude_usage(&body, now).ok_or_else(unreadable)
}

fn gemini_project(body: &str) -> Option<String> {
    let value: Value = serde_json::from_str(body).ok()?;
    let project = value.get("cloudaicompanionProject")?;
    project
        .as_str()
        .or_else(|| project.get("id").and_then(Value::as_str))
        .map(str::to_owned)
}

pub(super) fn fetch_gemini(env: &FetchEnv, now: i64) -> Result<QuotaSnapshot, FetchError> {
    let token = gemini_token(env, now)?;
    let base = &env.endpoints.gemini_base;
    let load = checked(send(
        &env.curl,
        &gemini_load_request(base, &token),
        env.timeout,
    )?)?;
    let project = gemini_project(&load);
    let spec = gemini_quota_request(base, &token, project.as_deref());
    let body = checked(send(&env.curl, &spec, env.timeout)?)?;
    parse_gemini_quota(&body, now).ok_or_else(unreadable)
}

pub(super) fn fetch_cursor(env: &FetchEnv, now: i64) -> Result<QuotaSnapshot, FetchError> {
    let token = cursor_token(env)?;
    let spec = cursor_request(&env.endpoints.cursor_usage, &token);
    let body = checked(send(&env.curl, &spec, env.timeout)?)?;
    parse_cursor_summary(&body, now).ok_or_else(unreadable)
}
