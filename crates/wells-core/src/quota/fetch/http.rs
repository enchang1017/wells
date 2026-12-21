use std::path::Path;
use std::process::Command;
use std::time::Duration;

use super::FetchError;
use crate::jira::{ToolError, curl_quote, run_tool};

const REPLY_MAX_BYTES: usize = 1024 * 1024;
const STATUS_MARKER: &str = "\n__WELLS_QUOTA_STATUS__:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpSpec {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpReply {
    pub status: u16,
    pub body: String,
}

#[must_use]
pub fn curl_config(spec: &HttpSpec, timeout: Duration) -> String {
    let mut lines = vec![
        format!("url = {}", curl_quote(&spec.url)),
        format!("request = {}", curl_quote(spec.method)),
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
    for (name, value) in &spec.headers {
        lines.push(format!(
            "header = {}",
            curl_quote(&format!("{name}: {value}"))
        ));
    }
    if let Some(body) = &spec.body {
        lines.push(format!("data-binary = {}", curl_quote(body)));
    }
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

fn split_reply(stdout: &str) -> Option<HttpReply> {
    let (body, status) = stdout.rsplit_once(STATUS_MARKER)?;
    Some(HttpReply {
        status: status.trim().parse().ok()?,
        body: body.to_owned(),
    })
}

pub fn send(curl: &Path, spec: &HttpSpec, timeout: Duration) -> Result<HttpReply, FetchError> {
    let mut command = Command::new(curl);
    command.args(["--disable", "--config", "-"]);
    let input = curl_config(spec, timeout).into_bytes();
    let out = run_tool(
        command,
        Some(input),
        timeout + Duration::from_secs(2),
        REPLY_MAX_BYTES,
    )
    .map_err(|err| match err {
        ToolError::NotFound => FetchError::ToolMissing("curl".to_owned()),
        ToolError::TimedOut(_) => FetchError::Network("timed out".to_owned()),
        ToolError::Failed(message) => FetchError::Failed(message),
    })?;
    if out.overflow {
        return Err(FetchError::Failed("the reply was too large".to_owned()));
    }
    if !out.status.success() {
        return Err(FetchError::Network(out.first_error_line()));
    }
    split_reply(&out.stdout_text()).ok_or_else(|| FetchError::Failed("no HTTP status".to_owned()))
}

pub(super) fn checked(reply: HttpReply) -> Result<String, FetchError> {
    match reply.status {
        200..=299 => Ok(reply.body),
        401 | 403 => Err(FetchError::ReLogin),
        429 => Err(FetchError::RateLimited),
        0 => Err(FetchError::Network("no reply".to_owned())),
        status => Err(FetchError::Failed(format!("HTTP {status}"))),
    }
}
