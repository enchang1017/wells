//! Pure state model, Attention Inbox sorting, and keyboard state machine for `wells-tui`.

use std::cmp::Ordering;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use wells_protocol::{AgentState, DaemonEvent, ProcessState, SessionId, SessionInfo};

/// Aggregated Attention Inbox counters across all tracked sessions.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct AttentionCounts {
    /// Running sessions in [`AgentState::Blocked`].
    pub blocked: usize,
    /// Running sessions in [`AgentState::Error`].
    pub error: usize,
    /// Running sessions in [`AgentState::Working`].
    pub working: usize,
    /// Running sessions in [`AgentState::Done`].
    pub done: usize,
    /// Running sessions in [`AgentState::Idle`].
    pub idle: usize,
    /// Sessions whose underlying process has exited.
    pub exited: usize,
    /// Total sessions tracked.
    pub total: usize,
}

/// Active keyboard input mode of the dashboard.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum InputMode {
    /// Standard list navigation and single-key command mode.
    #[default]
    Normal,
    /// Modal text input for sending a quick reply to the selected running session.
    QuickReply {
        /// Current text typed by the user.
        buffer: String,
    },
    /// Modal form for spawning a new managed session.
    NewSession {
        /// Optional human-readable session name.
        name: String,
        /// Optional command line (blank defaults to `$SHELL`).
        command: String,
        /// `false` focuses `name`, `true` focuses `command`.
        focus_command: bool,
    },
    /// Modal keyboard-shortcut help overlay.
    Help,
}

/// Side-effecting action returned by [`DashboardState::handle_key_event`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Pure UI state change (or ignored key); no daemon RPC required.
    None,
    /// Exit the dashboard cleanly.
    Quit,
    /// Re-fetch session list and selected terminal preview from the daemon.
    Refresh,
    /// Suspend the dashboard and attach interactively to the given session.
    Attach(SessionId),
    /// Send a quick reply (followed by carriage return) to the target session.
    SendReply {
        /// Target session ID.
        target: SessionId,
        /// Reply text to write.
        text: String,
    },
    /// Spawn a new session in the daemon.
    SpawnSession {
        /// Optional unique session name.
        name: Option<String>,
        /// Command and arguments (`empty` defaults to `$SHELL`).
        command: Vec<String>,
    },
    /// Terminate a running session's process group.
    KillSession(SessionId),
    /// Remove a session from the daemon registry.
    RemoveSession {
        /// Target session ID.
        target: SessionId,
        /// Whether to force-kill if still running.
        force: bool,
    },
}

/// Pure, testable UI state for the `wells` terminal dashboard.
#[derive(Debug, Clone)]
pub struct DashboardState {
    socket_label: String,
    sessions: Vec<SessionInfo>,
    selected_id: Option<SessionId>,
    preview_session_id: Option<SessionId>,
    preview_content: String,
    preview_lines: usize,
    preview_truncated: bool,
    mode: InputMode,
    banner: Option<String>,
    daemon_connected: bool,
}

impl Default for DashboardState {
    fn default() -> Self {
        Self::new("")
    }
}

impl DashboardState {
    /// Creates an empty dashboard state labeled with the target Unix socket path.
    pub fn new(socket_label: impl Into<String>) -> Self {
        Self {
            socket_label: socket_label.into(),
            sessions: Vec::new(),
            selected_id: None,
            preview_session_id: None,
            preview_content: String::new(),
            preview_lines: 0,
            preview_truncated: false,
            mode: InputMode::Normal,
            banner: None,
            daemon_connected: true,
        }
    }

    /// Display label for the connected daemon Unix socket.
    pub fn socket_label(&self) -> &str {
        &self.socket_label
    }

    /// Sessions sorted in Attention Inbox priority order.
    pub fn sessions(&self) -> &[SessionInfo] {
        &self.sessions
    }

    /// Currently selected session ID, if any.
    pub fn selected_id(&self) -> Option<&SessionId> {
        self.selected_id.as_ref()
    }

    /// Currently selected [`SessionInfo`], if any.
    pub fn selected_session(&self) -> Option<&SessionInfo> {
        let id = self.selected_id.as_ref()?;
        self.sessions.iter().find(|s| &s.id == id)
    }

    /// Index of the currently selected session in [`Self::sessions`], if any.
    pub fn selected_index(&self) -> Option<usize> {
        let id = self.selected_id.as_ref()?;
        self.sessions.iter().position(|s| &s.id == id)
    }

    /// Session ID that the current terminal preview corresponds to.
    pub fn preview_session_id(&self) -> Option<&SessionId> {
        self.preview_session_id.as_ref()
    }

    /// Latest rendered VT100 terminal preview text for the selected session.
    pub fn preview_content(&self) -> &str {
        &self.preview_content
    }

    /// Number of lines in the current terminal preview snapshot.
    pub fn preview_lines(&self) -> usize {
        self.preview_lines
    }

    /// Whether the current terminal preview was truncated by the scrollback buffer.
    pub fn preview_truncated(&self) -> bool {
        self.preview_truncated
    }

    /// Current keyboard input mode.
    pub fn mode(&self) -> &InputMode {
        &self.mode
    }

    /// Transient status banner shown in the footer, if any.
    pub fn banner(&self) -> Option<&str> {
        self.banner.as_deref()
    }

    /// Whether the event subscription to the daemon is currently connected.
    pub fn daemon_connected(&self) -> bool {
        self.daemon_connected
    }

    /// Updates the daemon connection indicator.
    pub fn set_daemon_connected(&mut self, connected: bool) {
        self.daemon_connected = connected;
    }

    /// Sets a transient status message displayed in the footer.
    pub fn set_banner(&mut self, msg: impl Into<String>) {
        self.banner = Some(msg.into());
    }

    /// Clears the transient footer banner.
    pub fn clear_banner(&mut self) {
        self.banner = None;
    }

    /// Replaces the tracked session list, applies Attention Inbox sorting, and preserves selection.
    pub fn set_sessions(&mut self, sessions: Vec<SessionInfo>) {
        let previous_selected = self.selected_id.clone();
        self.sessions = sessions;
        self.sort_and_reconcile_selection();
        if self.selected_id != previous_selected {
            self.clear_preview();
        }
    }

    /// Applies a single real-time [`DaemonEvent`] while keeping selection stable across re-sorts.
    pub fn apply_event(&mut self, event: &DaemonEvent) {
        let previous_selected = self.selected_id.clone();
        match event {
            DaemonEvent::SessionSpawned { session, .. } => {
                if let Some(existing) = self.sessions.iter_mut().find(|s| s.id == session.id) {
                    *existing = session.clone();
                } else {
                    self.sessions.push(session.clone());
                }
            }
            DaemonEvent::SessionStatusChanged {
                session_id,
                name,
                current,
                ..
            } => {
                if let Some(existing) = self.sessions.iter_mut().find(|s| &s.id == session_id) {
                    existing.status = current.clone();
                    if let Some(updated_name) = name {
                        existing.name = Some(updated_name.clone());
                    }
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
                name,
                exit_code,
                signal,
                timestamp_ms,
            } => {
                if let Some(existing) = self.sessions.iter_mut().find(|s| &s.id == session_id) {
                    existing.process = ProcessState::Exited {
                        exit_code: *exit_code,
                        signal: signal.clone(),
                        exited_at_ms: *timestamp_ms,
                    };
                    if let Some(updated_name) = name {
                        existing.name = Some(updated_name.clone());
                    }
                }
            }
            DaemonEvent::SessionRemoved { session_id, .. } => {
                self.sessions.retain(|s| &s.id != session_id);
            }
        }

        self.sort_and_reconcile_selection();
        if self.selected_id != previous_selected {
            self.clear_preview();
        }
    }

    /// Updates the terminal preview buffer for `session_id`.
    pub fn set_preview(
        &mut self,
        session_id: SessionId,
        content: String,
        lines: usize,
        truncated: bool,
    ) {
        self.preview_session_id = Some(session_id);
        self.preview_content = content;
        self.preview_lines = lines;
        self.preview_truncated = truncated;
    }

    /// Explicitly selects a session by ID if present in the session list.
    pub fn select_by_id(&mut self, id: &SessionId) -> bool {
        if self.sessions.iter().any(|s| &s.id == id) {
            if self.selected_id.as_ref() != Some(id) {
                self.selected_id = Some(id.clone());
                self.clear_preview();
            }
            true
        } else {
            false
        }
    }

    /// Moves selection one entry down in the Attention Inbox (clamped at the last item).
    pub fn select_next(&mut self) {
        if self.sessions.is_empty() {
            self.selected_id = None;
            self.clear_preview();
            return;
        }
        let next_idx = match self.selected_index() {
            Some(idx) => (idx + 1).min(self.sessions.len() - 1),
            None => 0,
        };
        let next_id = self.sessions[next_idx].id.clone();
        if self.selected_id.as_ref() != Some(&next_id) {
            self.selected_id = Some(next_id);
            self.clear_preview();
        }
    }

    /// Moves selection one entry up in the Attention Inbox (clamped at the first item).
    pub fn select_prev(&mut self) {
        if self.sessions.is_empty() {
            self.selected_id = None;
            self.clear_preview();
            return;
        }
        let prev_idx = match self.selected_index() {
            Some(idx) => idx.saturating_sub(1),
            None => 0,
        };
        let prev_id = self.sessions[prev_idx].id.clone();
        if self.selected_id.as_ref() != Some(&prev_id) {
            self.selected_id = Some(prev_id);
            self.clear_preview();
        }
    }

    /// Computes Attention Inbox summary counts across all tracked sessions.
    pub fn attention_counts(&self) -> AttentionCounts {
        let mut counts = AttentionCounts {
            total: self.sessions.len(),
            ..AttentionCounts::default()
        };
        for session in &self.sessions {
            if session.process.is_exited() {
                counts.exited += 1;
            } else {
                match session.status.state {
                    AgentState::Blocked => counts.blocked += 1,
                    AgentState::Error => counts.error += 1,
                    AgentState::Working => counts.working += 1,
                    AgentState::Done => counts.done += 1,
                    AgentState::Idle => counts.idle += 1,
                }
            }
        }
        counts
    }

    /// Pure keyboard event reducer mapping a [`KeyEvent`] to state updates and an [`Action`].
    pub fn handle_key_event(&mut self, key: KeyEvent) -> Action {
        if key.kind == KeyEventKind::Release {
            return Action::None;
        }

        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
        {
            return Action::Quit;
        }

        match &mut self.mode {
            InputMode::Normal => self.handle_normal_key(key),
            InputMode::QuickReply { .. } => self.handle_quick_reply_key(key),
            InputMode::NewSession { .. } => self.handle_new_session_key(key),
            InputMode::Help => {
                match key.code {
                    KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q') | KeyCode::Enter => {
                        self.mode = InputMode::Normal;
                    }
                    _ => {}
                }
                Action::None
            }
        }
    }

    fn handle_normal_key(&mut self, key: KeyEvent) -> Action {
        match key.code {
            KeyCode::Char('q') => Action::Quit,
            KeyCode::Char('j') | KeyCode::Down => {
                self.select_next();
                Action::None
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.select_prev();
                Action::None
            }
            KeyCode::Enter | KeyCode::Char('a') => match self.selected_session() {
                Some(session) if !session.process.is_exited() => Action::Attach(session.id.clone()),
                Some(_) => {
                    self.set_banner("Cannot attach: selected session has exited");
                    Action::None
                }
                None => {
                    self.set_banner("No session selected");
                    Action::None
                }
            },
            KeyCode::Char('s') => match self.selected_session() {
                Some(session) if !session.process.is_exited() => {
                    self.mode = InputMode::QuickReply {
                        buffer: String::new(),
                    };
                    self.clear_banner();
                    Action::None
                }
                Some(_) => {
                    self.set_banner("Cannot send reply: selected session has exited");
                    Action::None
                }
                None => {
                    self.set_banner("No session selected");
                    Action::None
                }
            },
            KeyCode::Char('n') => {
                self.mode = InputMode::NewSession {
                    name: String::new(),
                    command: String::new(),
                    focus_command: false,
                };
                self.clear_banner();
                Action::None
            }
            KeyCode::Char('K') => match self.selected_session() {
                Some(session) if !session.process.is_exited() => {
                    Action::KillSession(session.id.clone())
                }
                Some(_) => {
                    self.set_banner("Session has already exited");
                    Action::None
                }
                None => {
                    self.set_banner("No session selected");
                    Action::None
                }
            },
            KeyCode::Char('d') => match self.selected_session() {
                Some(session) if session.process.is_exited() => Action::RemoveSession {
                    target: session.id.clone(),
                    force: false,
                },
                Some(_) => {
                    self.set_banner(
                        "Cannot remove running session: press Shift+K to kill it first",
                    );
                    Action::None
                }
                None => {
                    self.set_banner("No session selected");
                    Action::None
                }
            },
            KeyCode::Char('r') => Action::Refresh,
            KeyCode::Char('?') => {
                self.mode = InputMode::Help;
                Action::None
            }
            _ => Action::None,
        }
    }

    fn handle_quick_reply_key(&mut self, key: KeyEvent) -> Action {
        match key.code {
            KeyCode::Esc => {
                self.mode = InputMode::Normal;
                Action::None
            }
            KeyCode::Enter => {
                let text = match std::mem::replace(&mut self.mode, InputMode::Normal) {
                    InputMode::QuickReply { buffer } => buffer,
                    _ => String::new(),
                };
                if text.is_empty() {
                    self.set_banner("Quick reply cancelled (empty message)");
                    return Action::None;
                }
                match self.selected_session() {
                    Some(session) if !session.process.is_exited() => Action::SendReply {
                        target: session.id.clone(),
                        text,
                    },
                    Some(_) => {
                        self.set_banner("Cannot send reply: selected session has exited");
                        Action::None
                    }
                    None => {
                        self.set_banner("No session selected");
                        Action::None
                    }
                }
            }
            KeyCode::Backspace => {
                if let InputMode::QuickReply { buffer } = &mut self.mode {
                    buffer.pop();
                }
                Action::None
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                if let InputMode::QuickReply { buffer } = &mut self.mode {
                    buffer.push(c);
                }
                Action::None
            }
            _ => Action::None,
        }
    }

    fn handle_new_session_key(&mut self, key: KeyEvent) -> Action {
        match key.code {
            KeyCode::Esc => {
                self.mode = InputMode::Normal;
                Action::None
            }
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down => {
                if let InputMode::NewSession { focus_command, .. } = &mut self.mode {
                    *focus_command = !*focus_command;
                }
                Action::None
            }
            KeyCode::Enter => {
                let (raw_name, raw_command) =
                    match std::mem::replace(&mut self.mode, InputMode::Normal) {
                        InputMode::NewSession { name, command, .. } => (name, command),
                        _ => (String::new(), String::new()),
                    };
                let trimmed_name = raw_name.trim();
                let name = (!trimmed_name.is_empty()).then(|| trimmed_name.to_owned());
                let command = parse_command_line(&raw_command);
                Action::SpawnSession { name, command }
            }
            KeyCode::Backspace => {
                if let InputMode::NewSession {
                    name,
                    command,
                    focus_command,
                } = &mut self.mode
                {
                    if *focus_command {
                        command.pop();
                    } else {
                        name.pop();
                    }
                }
                Action::None
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                if let InputMode::NewSession {
                    name,
                    command,
                    focus_command,
                } = &mut self.mode
                {
                    if *focus_command {
                        command.push(c);
                    } else {
                        name.push(c);
                    }
                }
                Action::None
            }
            _ => Action::None,
        }
    }

    fn clear_preview(&mut self) {
        self.preview_session_id = None;
        self.preview_content.clear();
        self.preview_lines = 0;
        self.preview_truncated = false;
    }

    fn sort_and_reconcile_selection(&mut self) {
        self.sessions.sort_by(compare_attention_priority);

        let selection_valid = self
            .selected_id
            .as_ref()
            .is_some_and(|id| self.sessions.iter().any(|s| &s.id == id));

        if !selection_valid {
            self.selected_id = self.sessions.first().map(|s| s.id.clone());
        }
    }
}

/// Priority rank for Attention Inbox ordering (lower value = higher priority).
///
/// Order: live `Blocked` (0) < live `Error` (1) < live `Working` (2) < live `Done` (3)
/// < live `Idle` (4) < `Exited` (5).
pub(crate) fn attention_rank(session: &SessionInfo) -> u8 {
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

/// Comparator implementing Attention Inbox ordering:
/// live `Blocked` > live `Error` > live `Working` > live `Done` > live `Idle` > `Exited`,
/// breaking ties by `status.updated_at_ms` desc -> `created_at_ms` desc -> `id` asc.
pub fn compare_attention_priority(a: &SessionInfo, b: &SessionInfo) -> Ordering {
    attention_rank(a)
        .cmp(&attention_rank(b))
        .then_with(|| b.status.updated_at_ms.cmp(&a.status.updated_at_ms))
        .then_with(|| b.created_at_ms.cmp(&a.created_at_ms))
        .then_with(|| a.id.cmp(&b.id))
}

/// Splits a simple command line string into argv tokens, supporting single and double quotes.
pub fn parse_command_line(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut has_token = false;

    for ch in input.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            has_token = true;
            continue;
        }
        if ch == '\\' && !in_single {
            escaped = true;
            has_token = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            has_token = true;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            has_token = true;
            continue;
        }
        if ch.is_whitespace() && !in_single && !in_double {
            if has_token {
                args.push(std::mem::take(&mut current));
                has_token = false;
            }
        } else {
            current.push(ch);
            has_token = true;
        }
    }

    if has_token {
        args.push(current);
    }

    args
}

#[cfg(test)]
mod tests {
    use super::*;
    use wells_protocol::{AgentStatus, DEFAULT_COLS, DEFAULT_ROWS};

    fn make_session(
        id: &str,
        name: Option<&str>,
        process: ProcessState,
        state: AgentState,
        updated_at_ms: u64,
        created_at_ms: u64,
    ) -> SessionInfo {
        SessionInfo {
            id: SessionId::new(id),
            name: name.map(str::to_owned),
            command: vec!["/bin/sh".into()],
            cwd: "/tmp".into(),
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            created_at_ms,
            process,
            status: AgentStatus {
                state,
                app: Some("claude".into()),
                message: None,
                updated_at_ms,
                attention: None,
            },
            meta: wells_protocol::SessionMeta::default(),
        }
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn attention_inbox_sorting_and_tie_breakers() {
        let running = ProcessState::Running { pid: 100 };
        let exited = ProcessState::Exited {
            exit_code: Some(0),
            signal: None,
            exited_at_ms: 900,
        };

        let sessions = vec![
            // Exited even with Blocked agent state must sort last!
            make_session(
                "s-exited",
                Some("done-old"),
                exited,
                AgentState::Blocked,
                999,
                999,
            ),
            make_session(
                "s-idle",
                Some("idle"),
                running.clone(),
                AgentState::Idle,
                500,
                100,
            ),
            make_session(
                "s-done",
                Some("done"),
                running.clone(),
                AgentState::Done,
                500,
                100,
            ),
            make_session(
                "s-work",
                Some("work"),
                running.clone(),
                AgentState::Working,
                500,
                100,
            ),
            make_session(
                "s-err",
                Some("err"),
                running.clone(),
                AgentState::Error,
                500,
                100,
            ),
            // Tie-break group for Blocked:
            // updated_at_ms desc -> created_at_ms desc -> id asc
            make_session(
                "s-blk-b",
                Some("blk-b"),
                running.clone(),
                AgentState::Blocked,
                200,
                100,
            ),
            make_session(
                "s-blk-a",
                Some("blk-a"),
                running.clone(),
                AgentState::Blocked,
                200,
                100,
            ),
            make_session(
                "s-blk-newer-created",
                Some("blk-c"),
                running.clone(),
                AgentState::Blocked,
                200,
                150,
            ),
            make_session(
                "s-blk-latest-upd",
                Some("blk-top"),
                running,
                AgentState::Blocked,
                300,
                50,
            ),
        ];

        let mut state = DashboardState::new("/tmp/test.sock");
        state.set_sessions(sessions);

        let ordered_ids: Vec<&str> = state.sessions().iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            ordered_ids,
            vec![
                "s-blk-latest-upd",
                "s-blk-newer-created",
                "s-blk-a",
                "s-blk-b",
                "s-err",
                "s-work",
                "s-done",
                "s-idle",
                "s-exited",
            ]
        );
        assert_eq!(
            state.selected_id().map(SessionId::as_str),
            Some("s-blk-latest-upd")
        );

        let counts = state.attention_counts();
        assert_eq!(
            counts,
            AttentionCounts {
                blocked: 4,
                error: 1,
                working: 1,
                done: 1,
                idle: 1,
                exited: 1,
                total: 9,
            }
        );
    }

    #[test]
    fn selection_stays_stable_across_resorts_and_handles_daemon_events() {
        let running = ProcessState::Running { pid: 10 };
        let mut state = DashboardState::new("/tmp/test.sock");
        state.set_sessions(vec![
            make_session(
                "s-1",
                Some("alpha"),
                running.clone(),
                AgentState::Working,
                100,
                100,
            ),
            make_session(
                "s-2",
                Some("beta"),
                running.clone(),
                AgentState::Idle,
                50,
                50,
            ),
        ]);

        // Move selection to s-2.
        state.select_next();
        assert_eq!(state.selected_id().map(SessionId::as_str), Some("s-2"));
        state.set_preview(SessionId::new("s-2"), "hello\n".into(), 1, false);

        // s-2 transitions to Blocked -> jumps to index 0, selection stays on s-2 and preview intact!
        state.apply_event(&DaemonEvent::SessionStatusChanged {
            session_id: SessionId::new("s-2"),
            name: Some("beta".into()),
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
        assert_eq!(state.sessions()[0].id.as_str(), "s-2");
        assert_eq!(state.selected_id().map(SessionId::as_str), Some("s-2"));
        assert_eq!(state.selected_index(), Some(0));
        assert_eq!(state.preview_content(), "hello\n");

        // Spawn a third session with Error state -> sits between Blocked (s-2) and Working (s-1).
        state.apply_event(&DaemonEvent::SessionSpawned {
            session: make_session("s-3", Some("gamma"), running, AgentState::Error, 250, 250),
            timestamp_ms: 250,
        });
        let ids: Vec<&str> = state.sessions().iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["s-2", "s-3", "s-1"]);
        assert_eq!(state.selected_id().map(SessionId::as_str), Some("s-2"));

        // s-2 exits -> drops to bottom, selection remains stably on s-2!
        state.apply_event(&DaemonEvent::SessionExited {
            session_id: SessionId::new("s-2"),
            name: Some("beta".into()),
            exit_code: Some(0),
            signal: None,
            timestamp_ms: 300,
        });
        let ids: Vec<&str> = state.sessions().iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["s-3", "s-1", "s-2"]);
        assert_eq!(state.selected_id().map(SessionId::as_str), Some("s-2"));
        assert!(
            state
                .selected_session()
                .expect("selected")
                .process
                .is_exited()
        );

        // s-2 is removed -> selection auto-falls back to first session (s-3) and clears old preview.
        state.apply_event(&DaemonEvent::SessionRemoved {
            session_id: SessionId::new("s-2"),
            name: Some("beta".into()),
            timestamp_ms: 350,
        });
        let ids: Vec<&str> = state.sessions().iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["s-3", "s-1"]);
        assert_eq!(state.selected_id().map(SessionId::as_str), Some("s-3"));
        assert!(state.preview_content().is_empty());
    }

    #[test]
    fn keyboard_navigation_actions_and_guards() {
        let running = ProcessState::Running { pid: 42 };
        let exited = ProcessState::Exited {
            exit_code: Some(0),
            signal: None,
            exited_at_ms: 200,
        };

        let mut state = DashboardState::new("/tmp/test.sock");
        state.set_sessions(vec![
            make_session(
                "s-run",
                Some("live"),
                running,
                AgentState::Blocked,
                100,
                100,
            ),
            make_session("s-dead", Some("dead"), exited, AgentState::Done, 100, 100),
        ]);

        // Initial selection is s-run (index 0).
        assert_eq!(
            state.handle_key_event(key(KeyCode::Enter)),
            Action::Attach(SessionId::new("s-run"))
        );
        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('a'))),
            Action::Attach(SessionId::new("s-run"))
        );
        assert_eq!(
            state.handle_key_event(KeyEvent::new(KeyCode::Char('K'), KeyModifiers::SHIFT)),
            Action::KillSession(SessionId::new("s-run"))
        );
        // Removing a running session is refused with a helpful banner.
        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('d'))),
            Action::None
        );
        assert!(
            state
                .banner()
                .expect("banner on remove running")
                .contains("Shift+K")
        );

        // Move down with j / Down to s-dead.
        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('j'))),
            Action::None
        );
        assert_eq!(state.selected_id().map(SessionId::as_str), Some("s-dead"));
        // Clamps at end.
        assert_eq!(state.handle_key_event(key(KeyCode::Down)), Action::None);
        assert_eq!(state.selected_id().map(SessionId::as_str), Some("s-dead"));

        // Exited session cannot attach, send reply, or kill, but CAN be removed with 'd'.
        assert_eq!(state.handle_key_event(key(KeyCode::Enter)), Action::None);
        assert!(
            state
                .banner()
                .expect("exited attach banner")
                .contains("exited")
        );
        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('s'))),
            Action::None
        );
        assert_eq!(state.mode(), &InputMode::Normal);
        assert_eq!(
            state.handle_key_event(KeyEvent::new(KeyCode::Char('K'), KeyModifiers::SHIFT)),
            Action::None
        );
        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('d'))),
            Action::RemoveSession {
                target: SessionId::new("s-dead"),
                force: false,
            }
        );

        // Move back up with k / Up.
        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('k'))),
            Action::None
        );
        assert_eq!(state.selected_id().map(SessionId::as_str), Some("s-run"));
        assert_eq!(state.handle_key_event(key(KeyCode::Up)), Action::None);
        assert_eq!(state.selected_id().map(SessionId::as_str), Some("s-run"));

        // Refresh, Help toggle, Quit, Ctrl-C.
        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('r'))),
            Action::Refresh
        );
        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('?'))),
            Action::None
        );
        assert_eq!(state.mode(), &InputMode::Help);
        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('?'))),
            Action::None
        );
        assert_eq!(state.mode(), &InputMode::Normal);
        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('q'))),
            Action::Quit
        );
        assert_eq!(
            state.handle_key_event(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Action::Quit
        );
    }

    #[test]
    fn quick_reply_modal_editing_submit_and_cancel() {
        let running = ProcessState::Running { pid: 42 };
        let mut state = DashboardState::new("/tmp/test.sock");
        state.set_sessions(vec![make_session(
            "s-1",
            Some("agent"),
            running,
            AgentState::Blocked,
            100,
            100,
        )]);

        // Enter QuickReply, type "yesx", backspace -> "yes", submit.
        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('s'))),
            Action::None
        );
        assert_eq!(
            state.mode(),
            &InputMode::QuickReply {
                buffer: String::new()
            }
        );
        for ch in ['y', 'e', 's', 'x'] {
            assert_eq!(state.handle_key_event(key(KeyCode::Char(ch))), Action::None);
        }
        assert_eq!(
            state.handle_key_event(key(KeyCode::Backspace)),
            Action::None
        );
        assert_eq!(
            state.mode(),
            &InputMode::QuickReply {
                buffer: "yes".into()
            }
        );
        assert_eq!(
            state.handle_key_event(key(KeyCode::Enter)),
            Action::SendReply {
                target: SessionId::new("s-1"),
                text: "yes".into(),
            }
        );
        assert_eq!(state.mode(), &InputMode::Normal);

        // Esc cancels without sending.
        state.handle_key_event(key(KeyCode::Char('s')));
        state.handle_key_event(key(KeyCode::Char('a')));
        assert_eq!(state.handle_key_event(key(KeyCode::Esc)), Action::None);
        assert_eq!(state.mode(), &InputMode::Normal);

        // Empty submit cancels cleanly with banner.
        state.handle_key_event(key(KeyCode::Char('s')));
        assert_eq!(state.handle_key_event(key(KeyCode::Enter)), Action::None);
        assert_eq!(state.mode(), &InputMode::Normal);
        assert!(
            state
                .banner()
                .expect("empty reply banner")
                .contains("empty")
        );
    }

    #[test]
    fn new_session_modal_tab_edit_submit_and_cancel() {
        let mut state = DashboardState::new("/tmp/test.sock");

        assert_eq!(
            state.handle_key_event(key(KeyCode::Char('n'))),
            Action::None
        );
        assert_eq!(
            state.mode(),
            &InputMode::NewSession {
                name: String::new(),
                command: String::new(),
                focus_command: false,
            }
        );

        for ch in "worker-1x".chars() {
            state.handle_key_event(key(KeyCode::Char(ch)));
        }
        state.handle_key_event(key(KeyCode::Backspace));

        // Tab switches focus to command field.
        state.handle_key_event(key(KeyCode::Tab));
        for ch in "/bin/sh -c 'echo hi'".chars() {
            state.handle_key_event(key(KeyCode::Char(ch)));
        }

        assert_eq!(
            state.handle_key_event(key(KeyCode::Enter)),
            Action::SpawnSession {
                name: Some("worker-1".into()),
                command: vec!["/bin/sh".into(), "-c".into(), "echo hi".into()],
            }
        );
        assert_eq!(state.mode(), &InputMode::Normal);

        // Blank fields spawn default shell with no name.
        state.handle_key_event(key(KeyCode::Char('n')));
        assert_eq!(
            state.handle_key_event(key(KeyCode::Enter)),
            Action::SpawnSession {
                name: None,
                command: Vec::new(),
            }
        );

        // Esc cancels modal.
        state.handle_key_event(key(KeyCode::Char('n')));
        state.handle_key_event(key(KeyCode::Char('x')));
        assert_eq!(state.handle_key_event(key(KeyCode::Esc)), Action::None);
        assert_eq!(state.mode(), &InputMode::Normal);
    }

    #[test]
    fn parse_command_line_handles_quotes_and_spaces() {
        assert!(parse_command_line("   ").is_empty());
        assert_eq!(
            parse_command_line("claude --print"),
            vec!["claude", "--print"]
        );
        assert_eq!(
            parse_command_line("sh -c \"hello world\" 'a b'"),
            vec!["sh", "-c", "hello world", "a b"]
        );
    }
}
