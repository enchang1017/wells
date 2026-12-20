//! Lenient parsers for Claude Code and Codex transcripts: read only the fields Wells needs and
//! count lines in an unknown or damaged format instead of failing.

use serde_json::{Map, Value};

use super::Provider;
use super::time::parse_rfc3339_ms;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptMessage {
    pub role: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Transcript {
    pub format: String,
    pub session_id: Option<String>,
    pub cwd: Option<String>,
    pub model: Option<String>,
    pub summary: Option<String>,
    pub first_prompt: Option<String>,
    pub started_at_ms: Option<u64>,
    pub last_at_ms: Option<u64>,
    pub messages: Vec<TranscriptMessage>,
    pub recognized: u32,
    pub skipped: u32,
}

impl Transcript {
    fn note_time(&mut self, value: Option<&Value>) {
        let Some(ms) = value.and_then(Value::as_str).and_then(parse_rfc3339_ms) else {
            return;
        };
        self.started_at_ms = Some(self.started_at_ms.map_or(ms, |s| s.min(ms)));
        self.last_at_ms = Some(self.last_at_ms.map_or(ms, |l| l.max(ms)));
    }

    fn fill(slot: &mut Option<String>, value: Option<&Value>) {
        if slot.is_none()
            && let Some(text) = value.and_then(Value::as_str).map(str::trim)
            && !text.is_empty()
        {
            *slot = Some(text.to_owned());
        }
    }

    fn push_message(&mut self, role: &str, text: String, max_messages: usize) {
        let text = text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        if is_context_block(&text) {
            if self.cwd.is_none() {
                self.cwd = tag_value(&text, "cwd");
            }
            return;
        }
        if role == "user" && self.first_prompt.is_none() {
            self.first_prompt = Some(text.clone());
        }
        if self.messages.len() < max_messages {
            self.messages.push(TranscriptMessage {
                role: role.to_owned(),
                text,
            });
        }
    }
}

fn is_context_block(text: &str) -> bool {
    let text = text.trim_start();
    text.starts_with("Caveat:")
        || (text.starts_with('<')
            && text[1..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic()))
}

fn tag_value(text: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let start = text.find(&open)? + open.len();
    let end = text[start..].find(&format!("</{tag}>"))? + start;
    let value = text[start..end].trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn content_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .filter(|item| {
                matches!(
                    item.get("type").and_then(Value::as_str),
                    Some("text" | "input_text" | "output_text")
                )
            })
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn complete_lines(bytes: &[u8], complete: bool) -> impl Iterator<Item = &[u8]> {
    let end = if complete {
        bytes.len()
    } else {
        bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1)
    };
    bytes[..end]
        .split(|b| *b == b'\n')
        .filter(|line| !line.iter().all(u8::is_ascii_whitespace))
}

fn parse_claude_line(t: &mut Transcript, line: &Map<String, Value>, max: usize) -> bool {
    let Some(kind) = line.get("type").and_then(Value::as_str) else {
        return false;
    };
    Transcript::fill(&mut t.session_id, line.get("sessionId"));
    Transcript::fill(&mut t.cwd, line.get("cwd"));
    t.note_time(line.get("timestamp"));
    match kind {
        "summary" => Transcript::fill(&mut t.summary, line.get("summary")),
        "user" | "assistant" => {
            let message = line.get("message");
            Transcript::fill(&mut t.model, message.and_then(|m| m.get("model")));
            if line.get("isMeta").and_then(Value::as_bool) != Some(true) {
                let text = content_text(message.and_then(|m| m.get("content")));
                t.push_message(kind, text, max);
            }
        }
        _ => {}
    }
    true
}

fn codex_message(t: &mut Transcript, item: &Value, max: usize) {
    if item.get("type").and_then(Value::as_str) != Some("message") {
        return;
    }
    let role = item
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    if matches!(role, "user" | "assistant") {
        t.push_message(role, content_text(item.get("content")), max);
    }
}

fn codex_meta(t: &mut Transcript, meta: &Value) {
    Transcript::fill(&mut t.session_id, meta.get("id"));
    Transcript::fill(&mut t.cwd, meta.get("cwd"));
    Transcript::fill(&mut t.model, meta.get("model"));
    t.note_time(meta.get("timestamp"));
}

fn parse_codex_wrapped(t: &mut Transcript, kind: &str, payload: &Value, max: usize) {
    match kind {
        "session_meta" => codex_meta(t, payload),
        "turn_context" => {
            Transcript::fill(&mut t.cwd, payload.get("cwd"));
            Transcript::fill(&mut t.model, payload.get("model"));
        }
        "response_item" => codex_message(t, payload, max),
        _ => {}
    }
}

fn parse_codex_line(t: &mut Transcript, line: &Map<String, Value>, max: usize) -> Option<bool> {
    t.note_time(line.get("timestamp"));
    let kind = line.get("type").and_then(Value::as_str);
    if let (Some(kind), Some(payload)) = (kind, line.get("payload").filter(|p| p.is_object())) {
        parse_codex_wrapped(t, kind, payload, max);
        return Some(true);
    }
    if kind.is_none() && line.contains_key("id") && line.contains_key("timestamp") {
        codex_meta(t, &Value::Object(line.clone()));
        return Some(false);
    }
    if line.contains_key("record_type") {
        return Some(false);
    }
    kind?;
    codex_message(t, &Value::Object(line.clone()), max);
    Some(false)
}

fn parse_codex_legacy(t: &mut Transcript, doc: &Value, max: usize) -> bool {
    let (Some(session), Some(items)) = (doc.get("session"), doc.get("items")) else {
        return false;
    };
    let Some(items) = items.as_array() else {
        return false;
    };
    codex_meta(t, session);
    for item in items {
        codex_message(t, item, max);
    }
    t.recognized = 1 + u32::try_from(items.len()).unwrap_or(u32::MAX);
    t.format = "codex-json-legacy".to_owned();
    true
}

fn parse_lines(provider: Provider, bytes: &[u8], complete: bool, max: usize) -> Transcript {
    let mut t = Transcript::default();
    let mut wrapped = false;
    for raw in complete_lines(bytes, complete) {
        let parsed = serde_json::from_slice::<Value>(raw).ok();
        let Some(Value::Object(line)) = parsed else {
            t.skipped += 1;
            continue;
        };
        let known = match provider {
            Provider::Claude => parse_claude_line(&mut t, &line, max),
            Provider::Codex => parse_codex_line(&mut t, &line, max).is_some_and(|w| {
                wrapped |= w;
                true
            }),
        };
        if known {
            t.recognized += 1;
        } else {
            t.skipped += 1;
        }
    }
    t.format = match provider {
        Provider::Claude => "claude-jsonl",
        Provider::Codex if wrapped => "codex-jsonl-v2",
        Provider::Codex => "codex-jsonl-v1",
    }
    .to_owned();
    t
}

#[must_use]
pub fn parse_transcript(
    provider: Provider,
    bytes: &[u8],
    complete: bool,
    max_messages: usize,
) -> Transcript {
    if provider == Provider::Codex && complete {
        let trimmed = bytes.trim_ascii_start();
        if trimmed.first() == Some(&b'{')
            && let Ok(doc) = serde_json::from_slice::<Value>(trimmed)
        {
            let mut t = Transcript::default();
            if parse_codex_legacy(&mut t, &doc, max_messages) {
                return t;
            }
        }
    }
    parse_lines(provider, bytes, complete, max_messages)
}
