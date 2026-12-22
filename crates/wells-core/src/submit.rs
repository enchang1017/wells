use std::time::Duration;

use tokio::time::Instant;
use wells_protocol::JsonRpcError;

pub const PASTE_START: &[u8] = b"\x1b[200~";
pub const PASTE_END: &[u8] = b"\x1b[201~";
pub const SUBMIT_KEY: &[u8] = b"\r";

const PASTE_END_STR: &str = "\x1b[201~";
const MIN_PROBE_CHARS: usize = 3;
const MAX_PROBE_CHARS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubmitTiming {
    pub enter_min_delay: Duration,
    pub enter_max_delay: Duration,
    pub verify_window: Duration,
    pub poll_interval: Duration,
    pub max_enter_attempts: usize,
}

impl Default for SubmitTiming {
    fn default() -> Self {
        Self {
            enter_min_delay: Duration::from_millis(80),
            enter_max_delay: Duration::from_millis(250),
            verify_window: Duration::from_millis(500),
            poll_interval: Duration::from_millis(15),
            max_enter_attempts: 3,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InputLineProbe {
    pub bracketed_paste: bool,
    pub previous_row: String,
    pub cursor_row: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitConfirmation {
    NotRequested,
    Confirmed,
    Unverified,
    Stuck,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubmitOutcome {
    pub bytes_written: usize,
    pub enter_attempts: usize,
    pub confirmation: SubmitConfirmation,
}

impl SubmitOutcome {
    pub fn is_stuck(&self) -> bool {
        self.confirmation == SubmitConfirmation::Stuck
    }

    pub fn stuck_message(&self, target: &str) -> String {
        format!(
            "text was typed into {target} but Enter did not submit it after {} attempts; it is still pending in the input line",
            self.enter_attempts
        )
    }
}

pub trait SubmitTarget {
    fn write_bytes(&self, bytes: &[u8]) -> Result<usize, JsonRpcError>;
    fn probe(&self) -> InputLineProbe;
}

pub fn encode_submit_body(text: &str, bracketed: bool) -> Vec<u8> {
    if !bracketed {
        return text.as_bytes().to_vec();
    }
    let cleaned = text.replace(PASTE_END_STR, "");
    let mut out = Vec::with_capacity(cleaned.len() + PASTE_START.len() + PASTE_END.len());
    out.extend_from_slice(PASTE_START);
    out.extend_from_slice(cleaned.as_bytes());
    out.extend_from_slice(PASTE_END);
    out
}

pub fn submit_probe(text: &str) -> Option<String> {
    let last = text
        .lines()
        .rev()
        .map(squash)
        .find(|line| !line.is_empty())?;
    let chars: Vec<char> = last.chars().collect();
    if chars.len() < MIN_PROBE_CHARS {
        return None;
    }
    let start = chars.len().saturating_sub(MAX_PROBE_CHARS);
    Some(chars[start..].iter().collect())
}

pub fn input_still_pending(probe: &str, line: &InputLineProbe) -> bool {
    let needle = squash(probe);
    let cursor = squash(&line.cursor_row);
    if needle.is_empty() || cursor.is_empty() {
        return false;
    }
    if cursor.contains(&needle) {
        return true;
    }
    let joined = format!("{}{cursor}", squash(&line.previous_row));
    joined.ends_with(&needle)
}

fn squash(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_whitespace() && !c.is_control() && !is_box_drawing(*c))
        .collect()
}

fn is_box_drawing(c: char) -> bool {
    ('\u{2500}'..='\u{259f}').contains(&c)
}

pub async fn submit_text<T: SubmitTarget>(
    target: &T,
    text: &str,
    timing: &SubmitTiming,
) -> Result<SubmitOutcome, JsonRpcError> {
    let body = encode_submit_body(text, target.probe().bracketed_paste);
    let mut bytes_written = if body.is_empty() {
        0
    } else {
        target.write_bytes(&body)?
    };
    let probe = submit_probe(text);
    let echoed = wait_for_echo(target, probe.as_deref(), timing).await;
    bytes_written += target.write_bytes(SUBMIT_KEY)?;
    let mut enter_attempts = 1;
    let Some(needle) = probe.filter(|_| echoed) else {
        return Ok(SubmitOutcome {
            bytes_written,
            enter_attempts,
            confirmation: SubmitConfirmation::Unverified,
        });
    };
    loop {
        if wait_until_submitted(target, &needle, timing).await {
            return Ok(SubmitOutcome {
                bytes_written,
                enter_attempts,
                confirmation: SubmitConfirmation::Confirmed,
            });
        }
        if enter_attempts >= timing.max_enter_attempts {
            return Ok(SubmitOutcome {
                bytes_written,
                enter_attempts,
                confirmation: SubmitConfirmation::Stuck,
            });
        }
        bytes_written += target.write_bytes(SUBMIT_KEY)?;
        enter_attempts += 1;
    }
}

async fn wait_for_echo<T: SubmitTarget>(
    target: &T,
    probe: Option<&str>,
    timing: &SubmitTiming,
) -> bool {
    let start = Instant::now();
    tokio::time::sleep(timing.enter_min_delay).await;
    loop {
        if probe.is_some_and(|needle| input_still_pending(needle, &target.probe())) {
            return true;
        }
        if start.elapsed() >= timing.enter_max_delay {
            return false;
        }
        tokio::time::sleep(timing.poll_interval).await;
    }
}

async fn wait_until_submitted<T: SubmitTarget>(
    target: &T,
    needle: &str,
    timing: &SubmitTiming,
) -> bool {
    let start = Instant::now();
    loop {
        tokio::time::sleep(timing.poll_interval).await;
        if !input_still_pending(needle, &target.probe()) {
            return true;
        }
        if start.elapsed() >= timing.verify_window {
            return false;
        }
    }
}

#[cfg(test)]
#[path = "submit_tests.rs"]
mod tests;
