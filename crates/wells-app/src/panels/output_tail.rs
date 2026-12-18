use crate::remote::SessionKey;
use crate::state::AppState;

pub const OUTPUT_TAIL_LINES: usize = 200;
pub const OUTPUT_LINE_CHARS: usize = 400;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OutputTail {
    pub lines: Vec<String>,
    pub truncated: bool,
}

/// Keeps the last `max_lines` lines (trailing blank lines dropped) and clips each line.
#[must_use]
pub fn tail_lines(content: &str, max_lines: usize, max_chars: usize) -> OutputTail {
    let mut lines: Vec<&str> = content.lines().collect();
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    let skip = lines.len().saturating_sub(max_lines);
    let truncated = skip > 0;
    let lines = lines[skip..]
        .iter()
        .map(|line| clip_line(line.trim_end(), max_chars))
        .collect();
    OutputTail { lines, truncated }
}

fn clip_line(line: &str, max_chars: usize) -> String {
    if line.chars().count() <= max_chars {
        return line.to_owned();
    }
    let mut clipped: String = line.chars().take(max_chars).collect();
    clipped.push('…');
    clipped
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputTarget {
    None,
    Local {
        id: String,
        label: String,
        exited: bool,
    },
    Remote(SessionKey),
    Gone(String),
}

impl OutputTarget {
    #[must_use]
    pub fn local_id(&self) -> Option<&str> {
        match self {
            Self::Local { id, .. } => Some(id),
            _ => None,
        }
    }
}

/// Picks the session the Output panel shows: the pinned one, else the focused pane's.
#[must_use]
pub fn resolve_output_target(state: &AppState, pinned: Option<&SessionKey>) -> OutputTarget {
    let key = pinned.cloned().or_else(|| {
        let pane = state.layout.focused_pane_id();
        state.layout.session_key_for_pane(pane)
    });
    let Some(key) = key else {
        return OutputTarget::None;
    };
    if !key.scope.is_local() {
        return OutputTarget::Remote(key);
    }
    match state.session_by_id(&key.id) {
        Some(session) => OutputTarget::Local {
            id: session.id.as_str().to_owned(),
            label: super::space_tree::session_label(session),
            exited: session.process.is_exited(),
        },
        None => OutputTarget::Gone(key.id),
    }
}
