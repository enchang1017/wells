//! Masks secrets before any Dev Tools output is shown: the F59 patterns (API keys, tokens,
//! bearer headers, `password=` values) plus every environment value in `kubectl describe`
//! and `docker inspect` output.

use serde_json::Value;
use wells_core::provider_history::{REDACTED, redact_secrets};

pub const MAX_LINE_CHARS: usize = 1000;

#[must_use]
pub fn redact_text(text: &str) -> String {
    redact_secrets(text)
}

#[must_use]
pub fn redact_line(line: &str) -> String {
    let clipped: String = line.chars().take(MAX_LINE_CHARS).collect();
    redact_secrets(&clipped)
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

fn is_reference(value: &str) -> bool {
    value.is_empty() || value.starts_with("<set to the key") || value.starts_with("(v1:")
}

fn mask_env_line(line: &str) -> String {
    let indent = indent_of(line);
    let body = line.trim_start();
    let Some((name, value)) = body.split_once(':') else {
        return line.to_owned();
    };
    let value = value.trim();
    if is_reference(value) || name.contains(' ') {
        return line.to_owned();
    }
    format!("{}{name}:  {REDACTED}", " ".repeat(indent))
}

/// Masks the value of every variable under an `Environment:` heading, then the usual patterns.
#[must_use]
pub fn redact_describe(text: &str) -> String {
    let mut out = Vec::new();
    let mut env_indent: Option<usize> = None;
    for line in text.lines() {
        let indent = indent_of(line);
        if let Some(header) = env_indent {
            if line.trim().is_empty() || indent <= header {
                env_indent = None;
            } else {
                out.push(mask_env_line(line));
                continue;
            }
        }
        if line.trim_start().starts_with("Environment:") && line.trim_end().ends_with(':') {
            env_indent = Some(indent);
        }
        out.push(line.to_owned());
    }
    out.iter()
        .map(|l| redact_line(l))
        .collect::<Vec<_>>()
        .join("\n")
}

fn mask_env_array(value: &mut Value) {
    let Some(items) = value.as_array_mut() else {
        return;
    };
    for item in items {
        if let Some(text) = item.as_str() {
            let name = text.split_once('=').map_or(text, |(name, _)| name);
            *item = Value::String(format!("{name}={REDACTED}"));
        }
    }
}

/// `docker inspect`: masks `Config.Env` values and pretty-prints, then applies the patterns.
#[must_use]
pub fn redact_inspect(raw: &str) -> String {
    let Ok(mut parsed) = serde_json::from_str::<Value>(raw) else {
        return redact_text(raw);
    };
    if let Some(containers) = parsed.as_array_mut() {
        for container in containers {
            if let Some(env) = container.pointer_mut("/Config/Env") {
                mask_env_array(env);
            }
        }
    }
    let pretty = serde_json::to_string_pretty(&parsed).unwrap_or_default();
    redact_text(&pretty)
}
