use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Instant;

use serde_json::{Value, json};

use super::{FetchEnv, FetchError};
use crate::jira::{ToolError, run_tool};
use crate::quota::{QuotaSnapshot, parse_agy_usage, parse_codex_rate_limits};

const RATE_LIMITS_ID: u64 = 2;
const AGY_MAX_BYTES: usize = 256 * 1024;

#[must_use]
pub fn codex_rpc_lines() -> Vec<String> {
    vec![
        json!({
            "id": 1,
            "method": "initialize",
            "params": {"clientInfo": {"name": "wells", "title": "Wells", "version": crate::BINARY_VERSION}}
        })
        .to_string(),
        json!({"method": "initialized"}).to_string(),
        json!({"id": RATE_LIMITS_ID, "method": "account/rateLimits/read"}).to_string(),
    ]
}

fn mentions_login(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    ["login", "log in", "sign in", "auth", "401", "unauthorized"]
        .iter()
        .any(|word| lower.contains(word))
}

fn stop(child: &mut Child) {
    if let Ok(pgid) = i32::try_from(child.id()) {
        unsafe {
            libc::killpg(pgid, libc::SIGKILL);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn read_reply(child: &mut Child, env: &FetchEnv) -> Result<Value, FetchError> {
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| FetchError::Failed("codex app-server has no output".to_owned()))?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + env.timeout;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let line = rx
            .recv_timeout(left)
            .map_err(|_| FetchError::Network("codex app-server did not answer".to_owned()))?;
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if value.get("id").and_then(Value::as_u64) == Some(RATE_LIMITS_ID) {
            return Ok(value);
        }
    }
}

fn ask_codex(child: &mut Child, env: &FetchEnv) -> Result<Value, FetchError> {
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| FetchError::Failed("codex app-server has no input".to_owned()))?;
    for line in codex_rpc_lines() {
        writeln!(stdin, "{line}")
            .map_err(|err| FetchError::Failed(format!("codex app-server: {err}")))?;
    }
    let reply = read_reply(child, env);
    drop(stdin);
    reply
}

pub(super) fn fetch_codex(env: &FetchEnv, now: i64) -> Result<QuotaSnapshot, FetchError> {
    let codex = env
        .find_binary("codex")
        .ok_or_else(|| FetchError::ToolMissing("codex".to_owned()))?;
    let mut command = Command::new(codex);
    command
        .arg("app-server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);
    if let Some(path) = &env.search_path {
        command.env("PATH", path);
    }
    let mut child = command
        .spawn()
        .map_err(|err| FetchError::Failed(format!("codex app-server: {err}")))?;
    let reply = ask_codex(&mut child, env);
    stop(&mut child);
    let reply = reply?;
    if let Some(error) = reply.get("error") {
        let message = error.get("message").and_then(Value::as_str).unwrap_or("");
        return Err(if mentions_login(message) {
            FetchError::ReLogin
        } else {
            FetchError::Failed(format!("codex: {message}"))
        });
    }
    parse_codex_rate_limits(&reply.to_string(), now)
        .ok_or_else(|| FetchError::Failed("The usage reply was not understood".to_owned()))
}

pub(super) fn fetch_agy(env: &FetchEnv, now: i64) -> Result<QuotaSnapshot, FetchError> {
    let agy = env
        .find_binary("agy")
        .ok_or_else(|| FetchError::ToolMissing("agy".to_owned()))?;
    let mut command = Command::new(agy);
    command.arg("usage");
    if let Some(path) = &env.search_path {
        command.env("PATH", path);
    }
    let out = run_tool(command, None, env.timeout, AGY_MAX_BYTES).map_err(|err| match err {
        ToolError::NotFound => FetchError::ToolMissing("agy".to_owned()),
        ToolError::TimedOut(_) => FetchError::Network("agy usage timed out".to_owned()),
        ToolError::Failed(message) => FetchError::Failed(message),
    })?;
    let text = out.stdout_text();
    if !out.status.success() {
        let detail = format!("{} {text}", out.stderr);
        return Err(if mentions_login(&detail) {
            FetchError::ReLogin
        } else {
            FetchError::Failed(format!("agy usage: {}", out.first_error_line()))
        });
    }
    parse_agy_usage(&text, now)
        .ok_or_else(|| FetchError::Failed("agy usage output was not understood".to_owned()))
}
