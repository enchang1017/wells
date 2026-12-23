//! Short human-readable session titles: captured from the first submitted input line and
//! resolved for display with explicit names taking precedence.

use std::path::Path;
use std::sync::{Arc, Mutex};

use wells_protocol::SessionId;

use crate::adapters::AgentRegistry;
use crate::persist::{SessionRecord, SessionStore};
use crate::provider_history::redact_secrets;

/// Maximum number of characters kept in an automatic session title.
pub const AUTO_TITLE_MAX_CHARS: usize = 40;

const LINE_BYTE_LIMIT: usize = 1024;
const MAX_REJECTED_LINES: usize = 8;

/// Normalizes `raw` into a single trimmed line of at most [`AUTO_TITLE_MAX_CHARS`] characters,
/// returning `None` for empty input and short menu answers such as `1`, `y`, or `/clear`.
pub fn normalize_title(raw: &str) -> Option<String> {
    let line = raw.lines().map(str::trim).find(|line| !line.is_empty())?;
    let flat = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if is_menu_answer(&flat) {
        return None;
    }
    Some(truncate_chars(&redact_secrets(&flat), AUTO_TITLE_MAX_CHARS))
}

fn is_menu_answer(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let slash_command = lower.starts_with('/') && !lower[1..].contains(['/', ' ']);
    text.chars().count() < 2
        || !text.chars().any(char::is_alphanumeric)
        || text
            .chars()
            .all(|c| c.is_ascii_digit() || c.is_ascii_punctuation())
        || matches!(lower.as_str(), "yes" | "no" | "ok" | "exit" | "quit")
        || slash_command
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(max.saturating_sub(1)).collect();
    cut = cut.trim_end().to_owned();
    cut.push('…');
    cut
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Escape {
    #[default]
    None,
    Esc,
    Csi,
    Osc,
    OscEsc,
    Ss3,
}

/// Rebuilds the first meaningful line typed or sent into a PTY from raw input bytes.
#[derive(Debug, Clone, Default)]
pub struct InputTitleCapture {
    line: Vec<u8>,
    csi: Vec<u8>,
    escape: Escape,
    in_paste: bool,
    rejected: usize,
    done: bool,
}

impl InputTitleCapture {
    /// Returns `true` once a title was produced or capture gave up.
    pub fn is_done(&self) -> bool {
        self.done
    }

    /// Feeds raw input bytes and returns the title the first time a meaningful line is submitted.
    pub fn feed(&mut self, bytes: &[u8]) -> Option<String> {
        for &byte in bytes {
            if self.done {
                return None;
            }
            if let Some(title) = self.feed_byte(byte) {
                return Some(title);
            }
        }
        None
    }

    fn feed_byte(&mut self, byte: u8) -> Option<String> {
        match self.escape {
            Escape::None => return self.plain_byte(byte),
            Escape::Esc => {
                self.escape = match byte {
                    b'[' => Escape::Csi,
                    b']' => Escape::Osc,
                    b'O' => Escape::Ss3,
                    _ => Escape::None,
                };
                self.csi.clear();
            }
            Escape::Csi => self.csi_byte(byte),
            Escape::Osc => {
                self.escape = match byte {
                    0x07 => Escape::None,
                    0x1b => Escape::OscEsc,
                    _ => Escape::Osc,
                }
            }
            Escape::OscEsc | Escape::Ss3 => self.escape = Escape::None,
        }
        None
    }

    fn csi_byte(&mut self, byte: u8) {
        if !(0x40..=0x7e).contains(&byte) {
            if self.csi.len() < 16 {
                self.csi.push(byte);
            }
            return;
        }
        self.escape = Escape::None;
        if byte == b'~' {
            match self.csi.as_slice() {
                b"200" => self.in_paste = true,
                b"201" => self.in_paste = false,
                _ => {}
            }
        }
    }

    fn plain_byte(&mut self, byte: u8) -> Option<String> {
        match byte {
            0x1b => self.escape = Escape::Esc,
            b'\r' | b'\n' if self.in_paste => self.push(b' '),
            b'\r' | b'\n' => return self.submit(),
            0x7f | 0x08 => self.pop_char(),
            0x03 | 0x15 => self.line.clear(),
            0x17 => self.pop_word(),
            b'\t' => self.push(b' '),
            byte if byte < 0x20 => {}
            byte => self.push(byte),
        }
        None
    }

    fn push(&mut self, byte: u8) {
        if self.line.len() < LINE_BYTE_LIMIT {
            self.line.push(byte);
        }
    }

    fn pop_char(&mut self) {
        while let Some(byte) = self.line.pop() {
            if byte & 0xC0 != 0x80 {
                break;
            }
        }
    }

    fn pop_word(&mut self) {
        while self.line.last() == Some(&b' ') {
            self.line.pop();
        }
        while self.line.last().is_some_and(|byte| *byte != b' ') {
            self.line.pop();
        }
    }

    fn submit(&mut self) -> Option<String> {
        let text = String::from_utf8_lossy(&self.line).into_owned();
        self.line.clear();
        if text.trim().is_empty() {
            return None;
        }
        match normalize_title(&text) {
            Some(title) => {
                self.done = true;
                Some(title)
            }
            None => {
                self.rejected += 1;
                self.done = self.rejected >= MAX_REJECTED_LINES;
                None
            }
        }
    }
}

/// Per-session capture state that persists the first meaningful input line once.
#[derive(Default)]
pub(crate) struct AutoTitleSlot {
    capture: Mutex<Option<InputTitleCapture>>,
    store: Option<Arc<SessionStore>>,
}

impl AutoTitleSlot {
    /// Captures input when `enabled` (sessions without an explicit name) and a store exists.
    pub(crate) fn new(store: Option<Arc<SessionStore>>, enabled: bool) -> Self {
        let active = enabled && store.is_some();
        Self {
            capture: Mutex::new(active.then(InputTitleCapture::default)),
            store,
        }
    }

    /// Feeds bytes written to the PTY of session `id`, persisting the title when one completes.
    pub(crate) fn observe(&self, id: &SessionId, bytes: &[u8]) {
        let title = {
            let Ok(mut guard) = self.capture.lock() else {
                return;
            };
            let Some(capture) = guard.as_mut() else {
                return;
            };
            let title = capture.feed(bytes);
            if capture.is_done() {
                *guard = None;
            }
            title
        };
        if let (Some(title), Some(store)) = (title, self.store.as_ref())
            && let Err(err) = store.set_auto_title(id, &title)
        {
            eprintln!("wells: failed to persist auto title for session {id}: {err}");
        }
    }
}

/// Returns the user-meaningful title of `record`: explicit name, captured auto title, or task
/// summary, in that order.
pub fn explicit_title(record: &SessionRecord) -> Option<String> {
    let named = record
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    named
        .or_else(|| record.auto_title.clone().filter(|t| !t.trim().is_empty()))
        .or_else(|| {
            record
                .meta
                .task_summary
                .as_deref()
                .and_then(normalize_title)
        })
}

/// Returns `<Agent> · <folder>` for `record`.
pub fn fallback_title(record: &SessionRecord, registry: &AgentRegistry) -> String {
    let kind = record
        .meta
        .agent_kind
        .clone()
        .unwrap_or_else(|| registry.detect_from_command(&record.command));
    let agent = registry
        .get(&kind)
        .map_or_else(|| kind.as_str().to_owned(), |a| a.display_name.clone());
    let cwd = record
        .meta
        .worktree_path
        .as_deref()
        .filter(|path| !path.trim().is_empty())
        .unwrap_or(&record.cwd);
    let folder = Path::new(cwd)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("~");
    format!("{agent} · {folder}")
}

/// Resolves the display title: explicit title, then `imported` provider title, then fallback.
pub fn record_title(
    record: &SessionRecord,
    registry: &AgentRegistry,
    imported: Option<&str>,
) -> String {
    explicit_title(record)
        .or_else(|| imported.and_then(normalize_title))
        .unwrap_or_else(|| fallback_title(record, registry))
}

#[cfg(test)]
#[path = "session_title_tests.rs"]
mod tests;
