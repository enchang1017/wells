use std::path::Path;
use std::process::Command;
use std::time::Duration;

use serde_json::Value;

use super::config::{JiraConfig, JiraFlavor, base64};
use super::model::error_messages;
use super::run::{ToolError, run_tool};

pub const HTTP_MAX_BYTES: usize = 2 * 1024 * 1024;
const STATUS_MARKER: &str = "\n__WELLS_HTTP_STATUS__:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JiraError {
    NotConfigured,
    NoToken,
    NotAuthenticated(String),
    NoPermission(String),
    NotFound(String),
    TimedOut(u64),
    Network(String),
    ToolMissing(String),
    Failed(String),
}

impl JiraError {
    #[must_use]
    pub fn summary(&self) -> String {
        match self {
            Self::NotConfigured => {
                "Jira is not set up: run `wells jira login --url <site> [--email <you>]`".to_owned()
            }
            Self::NoToken => "No Jira token in the Keychain: run `wells jira login`".to_owned(),
            Self::NotAuthenticated(m) => {
                format!("Jira rejected the login (401): {m} — run `wells jira login`")
            }
            Self::NoPermission(m) => format!("Permission denied by Jira (403): {m}"),
            Self::NotFound(m) => format!("Not found in Jira (404): {m}"),
            Self::TimedOut(secs) => format!("Jira did not answer within {secs}s"),
            Self::Network(m) => format!("Cannot reach Jira: {m}"),
            Self::ToolMissing(tool) => format!("`{tool}` is not on PATH"),
            Self::Failed(m) => format!("Jira request failed: {m}"),
        }
    }

    #[must_use]
    pub const fn is_uncertain(&self) -> bool {
        matches!(self, Self::TimedOut(_) | Self::Network(_))
    }
}

impl std::fmt::Display for JiraError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.summary())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
}

impl Method {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: Method,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub body: Option<Value>,
}

impl HttpRequest {
    #[must_use]
    pub fn get(path: impl Into<String>) -> Self {
        Self {
            method: Method::Get,
            path: path.into(),
            query: Vec::new(),
            body: None,
        }
    }

    #[must_use]
    pub fn send(method: Method, path: impl Into<String>, body: Value) -> Self {
        Self {
            method,
            path: path.into(),
            query: Vec::new(),
            body: Some(body),
        }
    }

    #[must_use]
    pub fn param(mut self, key: &str, value: &str) -> Self {
        self.query.push((key.to_owned(), value.to_owned()));
        self
    }
}

#[must_use]
pub fn percent_encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[must_use]
pub fn curl_quote(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for c in raw.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[must_use]
pub fn auth_header(config: &JiraConfig, token: &str) -> String {
    match (config.flavor, &config.email) {
        (JiraFlavor::Cloud, Some(email)) => {
            format!(
                "Authorization: Basic {}",
                base64(format!("{email}:{token}").as_bytes())
            )
        }
        _ => format!("Authorization: Bearer {token}"),
    }
}

#[must_use]
pub fn request_url(config: &JiraConfig, request: &HttpRequest) -> String {
    let mut url = format!("{}{}", config.base_url, request.path);
    for (index, (key, value)) in request.query.iter().enumerate() {
        url.push(if index == 0 { '?' } else { '&' });
        url.push_str(&percent_encode(key));
        url.push('=');
        url.push_str(&percent_encode(value));
    }
    url
}

#[must_use]
pub fn curl_config(
    config: &JiraConfig,
    token: &str,
    request: &HttpRequest,
    timeout: Duration,
) -> String {
    let mut lines = vec![
        format!("url = {}", curl_quote(&request_url(config, request))),
        format!("request = {}", curl_quote(request.method.as_str())),
        format!("header = {}", curl_quote(&auth_header(config, token))),
        "header = \"Accept: application/json\"".to_owned(),
        "header = \"X-Atlassian-Token: no-check\"".to_owned(),
        "proto = \"=https,http\"".to_owned(),
        "silent".to_owned(),
        "show-error".to_owned(),
        format!("max-time = {}", timeout.as_secs().max(1)),
        format!("connect-timeout = {}", timeout.as_secs().clamp(1, 5)),
        format!(
            "write-out = {}",
            curl_quote(&format!("{STATUS_MARKER}%{{http_code}}"))
        ),
    ];
    if let Some(body) = &request.body {
        lines.push("header = \"Content-Type: application/json\"".to_owned());
        lines.push(format!("data-binary = {}", curl_quote(&body.to_string())));
    }
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpReply {
    pub status: u16,
    pub body: String,
}

pub fn split_reply(stdout: &str) -> Option<HttpReply> {
    let (body, status) = stdout.rsplit_once(STATUS_MARKER)?;
    Some(HttpReply {
        status: status.trim().parse().ok()?,
        body: body.to_owned(),
    })
}

fn reply_message(reply: &HttpReply) -> String {
    serde_json::from_str::<Value>(&reply.body)
        .ok()
        .and_then(|v| error_messages(&v))
        .unwrap_or_else(|| format!("HTTP {}", reply.status))
}

pub fn classify_reply(reply: &HttpReply) -> Result<Option<Value>, JiraError> {
    match reply.status {
        200..=299 if reply.body.trim().is_empty() => Ok(None),
        200..=299 => serde_json::from_str(&reply.body)
            .map(Some)
            .map_err(|err| JiraError::Failed(format!("unexpected reply: {err}"))),
        401 => Err(JiraError::NotAuthenticated(reply_message(reply))),
        403 => Err(JiraError::NoPermission(reply_message(reply))),
        404 => Err(JiraError::NotFound(reply_message(reply))),
        0 => Err(JiraError::Network("no HTTP reply".to_owned())),
        _ => Err(JiraError::Failed(reply_message(reply))),
    }
}

#[must_use]
pub fn classify_curl_exit(code: Option<i32>, stderr: &str, timeout: Duration) -> JiraError {
    match code {
        Some(28) => JiraError::TimedOut(timeout.as_secs()),
        Some(5 | 6 | 7 | 35 | 52 | 55 | 56 | 60) => JiraError::Network(stderr.trim().to_owned()),
        _ => JiraError::Failed(stderr.trim().to_owned()),
    }
}

pub fn http_call(
    curl: &Path,
    config: &JiraConfig,
    token: &str,
    request: &HttpRequest,
    timeout: Duration,
) -> Result<Option<Value>, JiraError> {
    let mut command = Command::new(curl);
    command.args(["--disable", "--config", "-"]);
    let input = curl_config(config, token, request, timeout).into_bytes();
    let grace = timeout + Duration::from_secs(2);
    let out = match run_tool(command, Some(input), grace, HTTP_MAX_BYTES) {
        Ok(out) => out,
        Err(ToolError::NotFound) => return Err(JiraError::ToolMissing("curl".to_owned())),
        Err(ToolError::TimedOut(_)) => return Err(JiraError::TimedOut(timeout.as_secs())),
        Err(ToolError::Failed(message)) => return Err(JiraError::Failed(message)),
    };
    if out.overflow {
        return Err(JiraError::Failed(
            "the reply was larger than 2 MiB".to_owned(),
        ));
    }
    if !out.status.success() {
        return Err(classify_curl_exit(
            out.status.code(),
            &out.first_error_line(),
            timeout,
        ));
    }
    let reply = split_reply(&out.stdout_text())
        .ok_or_else(|| JiraError::Failed("curl returned no status".to_owned()))?;
    classify_reply(&reply)
}
