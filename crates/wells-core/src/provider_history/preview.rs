//! Read-only, bounded and redacted excerpt of one indexed transcript.

use super::parse::{TranscriptMessage, parse_transcript};
use super::redact::redact_secrets;
use super::scan::{head_limit, read_head};
use super::{ImportedSession, ParseStatus};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewLimits {
    pub messages: usize,
    pub chars_per_message: usize,
    pub total_chars: usize,
}

pub const PREVIEW_LIMITS: PreviewLimits = PreviewLimits {
    messages: 12,
    chars_per_message: 600,
    total_chars: 4000,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    pub messages: Vec<TranscriptMessage>,
    pub truncated: bool,
    pub missing: bool,
    pub status: ParseStatus,
    pub notes: Vec<String>,
}

fn clip(text: &str, max: usize) -> (String, bool) {
    if text.chars().count() <= max {
        return (text.to_owned(), false);
    }
    let mut cut: String = text.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    (cut, true)
}

fn bounded(
    messages: Vec<TranscriptMessage>,
    limits: PreviewLimits,
) -> (Vec<TranscriptMessage>, bool) {
    let mut out = Vec::new();
    let mut budget = limits.total_chars;
    let mut truncated = messages.len() > limits.messages;
    for message in messages.into_iter().take(limits.messages) {
        if budget == 0 {
            truncated = true;
            break;
        }
        let redacted = redact_secrets(&message.text);
        let (text, cut) = clip(&redacted, limits.chars_per_message.min(budget));
        truncated |= cut;
        budget = budget.saturating_sub(text.chars().count());
        out.push(TranscriptMessage {
            role: message.role,
            text,
        });
    }
    (out, truncated)
}

fn missing_preview(entry: &ImportedSession, error: &std::io::Error) -> Preview {
    let missing = error.kind() == std::io::ErrorKind::NotFound;
    let note = if missing {
        format!(
            "The transcript file is missing: {}. It may have been moved or deleted by {}.",
            entry.path.display(),
            entry.provider.label()
        )
    } else {
        format!("Wells could not read {}: {error}", entry.path.display())
    };
    Preview {
        messages: Vec::new(),
        truncated: false,
        missing,
        status: ParseStatus::Unreadable {
            error: error.to_string(),
        },
        notes: vec![note],
    }
}

#[must_use]
pub fn load_preview(entry: &ImportedSession, limits: PreviewLimits) -> Preview {
    let (bytes, complete) = match read_head(&entry.path, head_limit(&entry.path)) {
        Ok(read) => read,
        Err(err) => return missing_preview(entry, &err),
    };
    let t = parse_transcript(entry.provider, &bytes, complete, limits.messages + 1);
    let status = match (t.recognized, t.skipped) {
        (0, _) => ParseStatus::Unrecognized,
        (_, 0) => ParseStatus::Ok,
        (_, skipped_lines) => ParseStatus::Partial { skipped_lines },
    };
    let (messages, mut truncated) = bounded(t.messages, limits);
    truncated |= !complete;
    let mut notes: Vec<String> = status.note().into_iter().collect();
    if messages.is_empty() && t.recognized > 0 {
        notes.push("No user or assistant text was found in this transcript.".to_owned());
    }
    if std::fs::metadata(&entry.path).map(|m| m.len()).ok() != Some(entry.size) {
        notes.push("The file changed since the last scan.".to_owned());
    }
    Preview {
        messages,
        truncated,
        missing: false,
        status,
        notes,
    }
}
