//! Pure headless UI state and Attention Inbox reducer for `wells-app`.

use std::cmp::Ordering;

use wells_protocol::{AgentState, DaemonEvent, ProcessState, SessionInfo};

use crate::layout::{SessionFilter, WorkspaceLayout};

/// Aggregated Attention Inbox counts across all known sessions.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct AttentionCounts {
    /// Running sessions in [`AgentState::Blocked`] (`Needs You`).
    pub blocked: usize,
    /// Running sessions in [`AgentState::Error`].
    pub error: usize,
    /// Running sessions in [`AgentState::Working`].
    pub working: usize,
    /// Running sessions in [`AgentState::Done`].
    pub done: usize,
    /// Running sessions in [`AgentState::Idle`].
    pub idle: usize,
    /// Exited sessions.
    pub exited: usize,
    /// Total tracked sessions.
    pub total: usize,
}

impl AttentionCounts {
    /// Total running sessions needing immediate user attention (`blocked + error`).
    pub const fn needs_attention(&self) -> usize {
        self.blocked + self.error
    }
}

/// Modal input draft for spawning a new managed session (`+ New Session`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct NewSessionDraft {
    /// Whether the `+ New Session` overlay modal is visible.
    pub open: bool,
    /// Optional human-readable session name.
    pub name: String,
    /// Command line string (blank defaults to `$SHELL`).
    pub command: String,
    /// `false` focuses `name`, `true` focuses `command`.
    pub focus_command: bool,
}

impl NewSessionDraft {
    /// Opens a fresh modal draft with empty fields.
    pub fn open_fresh(&mut self) {
        self.open = true;
        self.name.clear();
        self.command.clear();
        self.focus_command = false;
    }

    /// Closes the modal draft without spawning.
    pub fn close(&mut self) {
        self.open = false;
    }

    /// Switches keyboard focus between `name` and `command`.
    pub fn toggle_focus(&mut self) {
        self.focus_command = !self.focus_command;
    }

    /// Appends text to the currently focused modal field.
    pub fn push_str(&mut self, text: &str) {
        if self.focus_command {
            self.command.push_str(text);
        } else {
            self.name.push_str(text);
        }
    }

    /// Deletes the last character from the currently focused modal field.
    pub fn backspace(&mut self) {
        if self.focus_command {
            self.command.pop();
        } else {
            self.name.pop();
        }
    }

    /// Extracts `(name, command_argv)` ready for `session.spawn`.
    pub fn to_spawn_args(&self) -> (Option<String>, Vec<String>) {
        let name = {
            let trimmed = self.name.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        };
        (name, split_command_line(&self.command))
    }
}

/// Splits a command line, keeping quoted strings and escaped whitespace intact.
pub fn split_command_line(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut chars = input.chars().peekable();
    let mut in_arg = false;
    let mut quote: Option<char> = None;

    while let Some(ch) = chars.next() {
        match quote {
            Some('\'') => {
                in_arg = true;
                if ch == '\'' {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            Some('"') => {
                in_arg = true;
                if ch == '\\' {
                    if let Some(next) = chars.next() {
                        current.push(next);
                    }
                } else if ch == '"' {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            Some(_) => unreachable!("only ' and \" open a quote"),
            None => {
                if ch == '\\' {
                    if let Some(next) = chars.next() {
                        current.push(next);
                        in_arg = true;
                    }
                } else if ch == '\'' || ch == '"' {
                    quote = Some(ch);
                    in_arg = true;
                } else if ch.is_whitespace() {
                    if in_arg {
                        args.push(std::mem::take(&mut current));
                        in_arg = false;
                    }
                } else {
                    current.push(ch);
                    in_arg = true;
                }
            }
        }
    }

    if in_arg || quote.is_some() {
        args.push(current);
    }
    args
}

/// Marks `pane` live only when `session_id` is the session the layout still wants.
pub fn note_live_pane(
    attached: &mut [Option<String>; 2],
    wanted: &[Option<String>; 2],
    pane: usize,
    session_id: &str,
) -> bool {
    if pane >= attached.len() || pane >= wanted.len() {
        return false;
    }
    if wanted[pane].as_deref() != Some(session_id) {
        return false;
    }
    attached[pane] = Some(session_id.to_owned());
    true
}

/// Pure, window-independent UI state for `wells-app`.
#[derive(Debug, Clone)]
pub struct AppState {
    /// All known sessions sorted in Attention Inbox urgency order.
    pub sessions: Vec<SessionInfo>,
    /// Persistent workspace layout (split mode, focused pane, pane assignments, filter).
    pub layout: WorkspaceLayout,
    /// Whether the background client is currently connected to `wells-core`.
    pub daemon_connected: bool,
    /// Transient status banner shown in the bottom bar.
    pub status_banner: Option<String>,
    /// `+ New Session` modal draft.
    pub new_session: NewSessionDraft,
    /// Draft text in the bottom quick-reply bar.
    pub quick_reply: String,
    /// Whether keyboard focus is currently captured by the quick-reply input.
    pub quick_reply_focused: bool,
}

impl Default for AppState {
    fn default() -> Self {
        Self::new(WorkspaceLayout::default())
    }
}

impl AppState {
    /// Creates a new [`AppState`] initialized with the given [`WorkspaceLayout`].
    pub fn new(mut layout: WorkspaceLayout) -> Self {
        layout.normalize();
        Self {
            sessions: Vec::new(),
            layout,
            daemon_connected: false,
            status_banner: None,
            new_session: NewSessionDraft::default(),
            quick_reply: String::new(),
            quick_reply_focused: false,
        }
    }

    /// Looks up a session by exact session ID string.
    pub fn session_by_id(&self, id: &str) -> Option<&SessionInfo> {
        self.sessions.iter().find(|s| s.id.as_str() == id)
    }

    /// Returns sessions matching the active [`SessionFilter`] in Attention Inbox urgency order.
    pub fn filtered_sessions(&self) -> Vec<&SessionInfo> {
        self.sessions
            .iter()
            .filter(|session| match self.layout.filter {
                SessionFilter::All => true,
                SessionFilter::Attention => {
                    !session.process.is_exited()
                        && matches!(
                            session.status.state,
                            AgentState::Blocked | AgentState::Error
                        )
                }
                SessionFilter::Running => !session.process.is_exited(),
                SessionFilter::Exited => session.process.is_exited(),
            })
            .collect()
    }

    /// Computes live Attention Inbox summary counters across all tracked sessions.
    pub fn attention_counts(&self) -> AttentionCounts {
        let mut counts = AttentionCounts {
            total: self.sessions.len(),
            ..AttentionCounts::default()
        };
        for session in &self.sessions {
            if session.process.is_exited() {
                counts.exited += 1;
                continue;
            }
            match session.status.state {
                AgentState::Blocked => counts.blocked += 1,
                AgentState::Error => counts.error += 1,
                AgentState::Working => counts.working += 1,
                AgentState::Done => counts.done += 1,
                AgentState::Idle => counts.idle += 1,
            }
        }
        counts
    }

    /// Replaces the full session list (e.g. after `session.list`), sorts by urgency,
    /// and clears any pane bindings pointing at sessions that no longer exist.
    ///
    /// Returns the pane indices whose bindings were cleared.
    pub fn apply_sessions(&mut self, sessions: Vec<SessionInfo>) -> Vec<usize> {
        self.sessions = sessions;
        self.sort_sessions();

        let mut cleared = Vec::new();
        for (idx, slot) in self.layout.pane_sessions.iter_mut().enumerate() {
            if let Some(bound_id) = slot.as_deref()
                && !self.sessions.iter().any(|s| s.id.as_str() == bound_id)
            {
                *slot = None;
                cleared.push(idx);
            }
        }
        cleared
    }

    /// Applies an incremental [`DaemonEvent`], preserving existing pane selections stably
    /// unless a session was removed.
    ///
    /// Returns the pane indices whose bindings were cleared (non-empty only on `SessionRemoved`).
    pub fn apply_event(&mut self, event: &DaemonEvent) -> Vec<usize> {
        let mut cleared = Vec::new();
        match event {
            DaemonEvent::SessionSpawned { session, .. } => {
                if let Some(existing) = self.sessions.iter_mut().find(|s| s.id == session.id) {
                    *existing = session.clone();
                } else {
                    self.sessions.push(session.clone());
                }
                self.sort_sessions();
            }
            DaemonEvent::SessionStatusChanged {
                session_id,
                current,
                ..
            } => {
                if let Some(existing) = self.sessions.iter_mut().find(|s| &s.id == session_id) {
                    existing.status = current.clone();
                    self.sort_sessions();
                }
            }
            DaemonEvent::SessionMetaUpdated {
                session_id,
                name,
                meta,
                ..
            } => {
                if let Some(existing) = self.sessions.iter_mut().find(|s| &s.id == session_id) {
                    existing.meta = meta.clone();
                    if let Some(updated_name) = name {
                        existing.name = Some(updated_name.clone());
                    }
                }
            }
            DaemonEvent::SessionExited {
                session_id,
                exit_code,
                signal,
                timestamp_ms,
                ..
            } => {
                if let Some(existing) = self.sessions.iter_mut().find(|s| &s.id == session_id) {
                    existing.process = ProcessState::Exited {
                        exit_code: *exit_code,
                        signal: signal.clone(),
                        exited_at_ms: *timestamp_ms,
                    };
                    self.sort_sessions();
                }
            }
            DaemonEvent::SessionRemoved { session_id, .. } => {
                self.sessions.retain(|s| &s.id != session_id);
                cleared = self.layout.remove_session(session_id.as_str());
            }
        }
        cleared
    }

    /// Sorts [`Self::sessions`] by Attention Inbox urgency:
    /// `Blocked` > `Error` > `Working` > `Done` > `Idle` > `Exited`,
    /// tie-breaking by `updated_at_ms` desc -> `created_at_ms` desc -> `id` asc.
    pub fn sort_sessions(&mut self) {
        self.sessions.sort_by(compare_session_urgency);
    }
}

/// Urgency rank for Attention Inbox sorting (lower number = higher priority).
pub fn session_urgency_rank(session: &SessionInfo) -> u8 {
    if session.process.is_exited() {
        return 5;
    }
    match session.status.state {
        AgentState::Blocked => 0,
        AgentState::Error => 1,
        AgentState::Working => 2,
        AgentState::Done => 3,
        AgentState::Idle => 4,
    }
}

/// Deterministic comparator implementing Attention Inbox urgency ordering.
pub fn compare_session_urgency(a: &SessionInfo, b: &SessionInfo) -> Ordering {
    session_urgency_rank(a)
        .cmp(&session_urgency_rank(b))
        .then_with(|| b.status.updated_at_ms.cmp(&a.status.updated_at_ms))
        .then_with(|| b.created_at_ms.cmp(&a.created_at_ms))
        .then_with(|| a.id.cmp(&b.id))
}

#[cfg(test)]
mod tests {
    use wells_protocol::{AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, SessionId};

    use super::*;

    fn mk_session(
        id: &str,
        state: AgentState,
        exited: bool,
        updated_at_ms: u64,
        created_at_ms: u64,
    ) -> SessionInfo {
        SessionInfo {
            id: SessionId::new(id),
            name: Some(format!("name-{id}")),
            command: vec!["zsh".into()],
            cwd: "/tmp".into(),
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            created_at_ms,
            process: if exited {
                ProcessState::Exited {
                    exit_code: Some(0),
                    signal: None,
                    exited_at_ms: updated_at_ms,
                }
            } else {
                ProcessState::Running { pid: 100 }
            },
            status: AgentStatus {
                state,
                app: Some("claude".into()),
                message: Some(format!("msg-{id}")),
                updated_at_ms,
                attention: None,
            },
            meta: wells_protocol::SessionMeta::default(),
        }
    }

    #[test]
    fn attention_inbox_sorts_by_urgency_then_recency_then_id() {
        let mut state = AppState::default();
        state.apply_sessions(vec![
            mk_session("s-exited", AgentState::Blocked, true, 900, 900),
            mk_session("s-idle", AgentState::Idle, false, 800, 800),
            mk_session("s-done", AgentState::Done, false, 700, 700),
            mk_session("s-working", AgentState::Working, false, 600, 600),
            mk_session("s-error", AgentState::Error, false, 500, 500),
            mk_session("s-blocked-old", AgentState::Blocked, false, 100, 100),
            mk_session("s-blocked-b", AgentState::Blocked, false, 200, 150),
            mk_session("s-blocked-a", AgentState::Blocked, false, 200, 150),
        ]);

        let ids: Vec<&str> = state.sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "s-blocked-a",
                "s-blocked-b",
                "s-blocked-old",
                "s-error",
                "s-working",
                "s-done",
                "s-idle",
                "s-exited",
            ]
        );

        let counts = state.attention_counts();
        assert_eq!(counts.blocked, 3);
        assert_eq!(counts.error, 1);
        assert_eq!(counts.working, 1);
        assert_eq!(counts.done, 1);
        assert_eq!(counts.idle, 1);
        assert_eq!(counts.exited, 1);
        assert_eq!(counts.total, 8);
        assert_eq!(counts.needs_attention(), 4);
    }

    #[test]
    fn filter_tabs_select_expected_subsets() {
        let mut state = AppState::default();
        state.apply_sessions(vec![
            mk_session("s-blocked", AgentState::Blocked, false, 10, 10),
            mk_session("s-error", AgentState::Error, false, 20, 20),
            mk_session("s-work", AgentState::Working, false, 30, 30),
            mk_session("s-exit", AgentState::Done, true, 40, 40),
        ]);

        state.layout.filter = SessionFilter::All;
        assert_eq!(state.filtered_sessions().len(), 4);

        state.layout.filter = SessionFilter::Attention;
        let attn: Vec<&str> = state
            .filtered_sessions()
            .into_iter()
            .map(|s| s.id.as_str())
            .collect();
        assert_eq!(attn, vec!["s-blocked", "s-error"]);

        state.layout.filter = SessionFilter::Running;
        assert_eq!(state.filtered_sessions().len(), 3);

        state.layout.filter = SessionFilter::Exited;
        let exited: Vec<&str> = state
            .filtered_sessions()
            .into_iter()
            .map(|s| s.id.as_str())
            .collect();
        assert_eq!(exited, vec!["s-exit"]);
    }

    #[test]
    fn daemon_events_update_state_and_clear_removed_pane_bindings() {
        let mut state = AppState::default();
        state.layout.split();

        let s1 = mk_session("s-1", AgentState::Idle, false, 100, 100);
        let s2 = mk_session("s-2", AgentState::Working, false, 150, 150);

        state.apply_event(&DaemonEvent::SessionSpawned {
            session: s1,
            timestamp_ms: 100,
        });
        state.apply_event(&DaemonEvent::SessionSpawned {
            session: s2,
            timestamp_ms: 150,
        });

        state.layout.assign_session_to_pane(0, "s-1");
        state.layout.assign_session_to_pane(1, "s-2");

        // Status change promotes s-1 to #1 while preserving pane bindings.
        state.apply_event(&DaemonEvent::SessionStatusChanged {
            session_id: SessionId::new("s-1"),
            name: Some("name-s-1".into()),
            previous: AgentStatus::default(),
            current: AgentStatus {
                state: AgentState::Blocked,
                app: Some("claude".into()),
                message: Some("Approve?".into()),
                updated_at_ms: 200,
                attention: None,
            },
            timestamp_ms: 200,
        });
        assert_eq!(state.sessions[0].id.as_str(), "s-1");
        assert_eq!(state.layout.pane_sessions[0].as_deref(), Some("s-1"));
        assert_eq!(state.layout.pane_sessions[1].as_deref(), Some("s-2"));

        // Exit demotes s-1 below running s-2.
        state.apply_event(&DaemonEvent::SessionExited {
            session_id: SessionId::new("s-1"),
            name: Some("name-s-1".into()),
            exit_code: Some(0),
            signal: None,
            timestamp_ms: 300,
        });
        assert_eq!(state.sessions[0].id.as_str(), "s-2");
        assert!(state.session_by_id("s-1").unwrap().process.is_exited());

        // Removal clears pane 0 binding and returns [0].
        let cleared = state.apply_event(&DaemonEvent::SessionRemoved {
            session_id: SessionId::new("s-1"),
            name: None,
            timestamp_ms: 400,
        });
        assert_eq!(cleared, vec![0]);
        assert_eq!(state.layout.pane_sessions[0], None);
        assert_eq!(state.layout.pane_sessions[1].as_deref(), Some("s-2"));
        assert_eq!(state.sessions.len(), 1);
    }

    #[test]
    fn new_session_draft_editing_and_spawn_arg_parsing() {
        let mut draft = NewSessionDraft::default();
        draft.open_fresh();
        assert!(draft.open);
        assert!(!draft.focus_command);

        draft.push_str("agent-1x");
        draft.backspace();
        draft.toggle_focus();
        assert!(draft.focus_command);

        draft.push_str("claude --print");
        let (name, cmd) = draft.to_spawn_args();
        assert_eq!(name.as_deref(), Some("agent-1"));
        assert_eq!(cmd, vec!["claude".to_owned(), "--print".to_owned()]);

        draft.command = r#"sh -c "echo hello""#.to_owned();
        let (_, quoted) = draft.to_spawn_args();
        assert_eq!(
            quoted,
            vec!["sh".to_owned(), "-c".to_owned(), "echo hello".to_owned()]
        );
        assert_eq!(
            split_command_line(r#"echo 'a b' c"#),
            vec!["echo".to_owned(), "a b".to_owned(), "c".to_owned()]
        );
        assert!(split_command_line("   ").is_empty());

        draft.close();
        assert!(!draft.open);
    }

    #[test]
    fn live_pane_requires_the_wanted_session_id() {
        let mut attached = [None, None];
        let wanted = [Some("s-1".to_owned()), None];
        assert!(!note_live_pane(&mut attached, &wanted, 0, "s-2"));
        assert_eq!(attached[0], None);
        assert!(note_live_pane(&mut attached, &wanted, 0, "s-1"));
        assert_eq!(attached[0].as_deref(), Some("s-1"));
        assert!(!note_live_pane(&mut attached, &wanted, 1, "s-1"));
    }
}
