//! Pure `ratatui` rendering for the `wells` terminal UI dashboard.

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use wells_protocol::{AgentState, ProcessState, SessionInfo};

use crate::state::{DashboardState, InputMode};

/// Renders the entire `wells` dashboard frame from pure [`DashboardState`].
pub fn render(frame: &mut Frame, state: &DashboardState) {
    let area = frame.area();
    if area.width == 0 || area.height == 0 {
        return;
    }

    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(6),
            Constraint::Length(2),
        ])
        .split(area);

    render_header(frame, vertical[0], state);
    render_main(frame, vertical[1], state);
    render_footer(frame, vertical[2], state);

    match state.mode() {
        InputMode::Normal => {}
        InputMode::QuickReply { buffer } => render_quick_reply_modal(frame, area, state, buffer),
        InputMode::NewSession {
            name,
            command,
            focus_command,
        } => render_new_session_modal(frame, area, name, command, *focus_command),
        InputMode::Help => render_help_modal(frame, area),
    }
}

fn render_header(frame: &mut Frame, area: Rect, state: &DashboardState) {
    let counts = state.attention_counts();
    let conn_span = if state.daemon_connected() {
        Span::styled("● live", Style::default().fg(Color::Green))
    } else {
        Span::styled("○ disconnected", Style::default().fg(Color::Red))
    };

    let blocked_style = if counts.blocked > 0 {
        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let error_style = if counts.error > 0 {
        Style::default()
            .fg(Color::LightRed)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let working_style = if counts.working > 0 {
        Style::default().fg(Color::Yellow)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let done_style = if counts.done > 0 {
        Style::default().fg(Color::Green)
    } else {
        Style::default().fg(Color::DarkGray)
    };

    let mut spans = vec![
        Span::styled(
            " wells ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(format!("! blocked:{}", counts.blocked), blocked_style),
        Span::raw("  "),
        Span::styled(format!("x error:{}", counts.error), error_style),
        Span::raw("  "),
        Span::styled(format!("* working:{}", counts.working), working_style),
        Span::raw("  "),
        Span::styled(format!("✓ done:{}", counts.done), done_style),
        Span::raw("  "),
        Span::styled(
            format!("total:{}", counts.total),
            Style::default().fg(Color::White),
        ),
        Span::raw("  │  "),
        conn_span,
    ];

    if !state.socket_label().is_empty() {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(
            state.socket_label(),
            Style::default().fg(Color::DarkGray),
        ));
    }

    let header = Paragraph::new(Line::from(spans)).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::DarkGray)),
    );
    frame.render_widget(header, area);
}

fn render_main(frame: &mut Frame, area: Rect, state: &DashboardState) {
    let panes = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(34), Constraint::Percentage(66)])
        .split(area);

    render_inbox_sidebar(frame, panes[0], state);
    render_detail_pane(frame, panes[1], state);
}

fn render_inbox_sidebar(frame: &mut Frame, area: Rect, state: &DashboardState) {
    let title = format!(" Attention Inbox ({}) ", state.sessions().len());
    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan));

    if state.sessions().is_empty() {
        let empty = Paragraph::new(Text::from(vec![
            Line::from(""),
            Line::from(Span::styled(
                "No managed sessions yet.",
                Style::default()
                    .fg(Color::Gray)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(Span::styled(
                "Press 'n' to spawn a new session",
                Style::default().fg(Color::DarkGray),
            )),
            Line::from(Span::styled(
                "or run `wells run --bg ...`.",
                Style::default().fg(Color::DarkGray),
            )),
        ]))
        .alignment(Alignment::Center)
        .block(block);
        frame.render_widget(empty, area);
        return;
    }

    let max_snippet = area.width.saturating_sub(6) as usize;
    let items: Vec<ListItem> = state
        .sessions()
        .iter()
        .map(|session| build_inbox_item(session, max_snippet))
        .collect();

    let list = List::new(items)
        .block(block)
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("▸ ");

    let mut list_state = ListState::default();
    list_state.select(state.selected_index());
    frame.render_stateful_widget(list, area, &mut list_state);
}

fn build_inbox_item(session: &SessionInfo, max_snippet: usize) -> ListItem<'static> {
    let (icon, state_label, badge_style) = session_badge(session);
    let label = session_display_name(session);

    let mut primary_spans = vec![
        Span::styled(format!("{icon} "), badge_style),
        Span::styled(format!("[{state_label}] "), badge_style),
        Span::styled(label, Style::default().add_modifier(Modifier::BOLD)),
    ];

    if let Some(app) = &session.status.app {
        primary_spans.push(Span::styled(
            format!(" ({app})"),
            Style::default().fg(Color::Cyan),
        ));
    }

    let mut lines = vec![Line::from(primary_spans)];
    if let Some(msg) = session.status.message.as_deref()
        && !msg.trim().is_empty()
    {
        let snippet = truncate_str(msg.trim(), max_snippet.max(12));
        lines.push(Line::from(Span::styled(
            format!("  {snippet}"),
            Style::default().fg(Color::Gray),
        )));
    }

    ListItem::new(lines)
}

fn render_detail_pane(frame: &mut Frame, area: Rect, state: &DashboardState) {
    let right = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(5), Constraint::Min(3)])
        .split(area);

    render_metadata_strip(frame, right[0], state);
    render_terminal_preview(frame, right[1], state);
}

fn render_metadata_strip(frame: &mut Frame, area: Rect, state: &DashboardState) {
    let block = Block::default()
        .title(" Session Details ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::DarkGray));

    let Some(session) = state.selected_session() else {
        let placeholder = Paragraph::new(Span::styled(
            "No session selected. Press 'n' to spawn a session or '?' for help.",
            Style::default().fg(Color::DarkGray),
        ))
        .block(block);
        frame.render_widget(placeholder, area);
        return;
    };

    let (icon, state_label, badge_style) = session_badge(session);
    let name_display = session.name.as_deref().unwrap_or("-");
    let app_display = session.status.app.as_deref().unwrap_or("-");
    let msg_display = session.status.message.as_deref().unwrap_or("-");
    let process_display = format_process_state(&session.process);
    let command_display = if session.command.is_empty() {
        "$SHELL".to_owned()
    } else {
        session.command.join(" ")
    };

    let lines = vec![
        Line::from(vec![
            Span::styled("ID: ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                session.id.as_str(),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("   "),
            Span::styled("Name: ", Style::default().fg(Color::DarkGray)),
            Span::raw(name_display),
            Span::raw("   "),
            Span::styled("Process: ", Style::default().fg(Color::DarkGray)),
            Span::raw(process_display),
        ]),
        Line::from(vec![
            Span::styled("State: ", Style::default().fg(Color::DarkGray)),
            Span::styled(format!("{icon} {state_label}"), badge_style),
            Span::raw("   "),
            Span::styled("App: ", Style::default().fg(Color::DarkGray)),
            Span::styled(app_display, Style::default().fg(Color::Cyan)),
            Span::raw("   "),
            Span::styled("Msg: ", Style::default().fg(Color::DarkGray)),
            Span::raw(msg_display),
        ]),
        Line::from(vec![
            Span::styled("Cmd: ", Style::default().fg(Color::DarkGray)),
            Span::raw(command_display),
            Span::raw("   "),
            Span::styled("Cwd: ", Style::default().fg(Color::DarkGray)),
            Span::styled(session.cwd.as_str(), Style::default().fg(Color::DarkGray)),
        ]),
    ];

    let meta = Paragraph::new(lines).block(block);
    frame.render_widget(meta, area);
}

fn render_terminal_preview(frame: &mut Frame, area: Rect, state: &DashboardState) {
    let title = if state.preview_truncated() {
        " Terminal Preview (truncated) "
    } else {
        " Terminal Preview "
    };
    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::DarkGray));

    let inner = block.inner(area);

    let Some(selected) = state.selected_session() else {
        let empty = Paragraph::new(Span::styled(
            "Select a session on the left to inspect its live terminal screen.",
            Style::default().fg(Color::DarkGray),
        ))
        .block(block);
        frame.render_widget(empty, area);
        return;
    };

    let preview_matches = state
        .preview_session_id()
        .is_none_or(|pid| pid == &selected.id);
    let content = if preview_matches {
        state.preview_content()
    } else {
        ""
    };

    if content.is_empty() {
        let empty = Paragraph::new(Span::styled(
            "(no terminal output yet)",
            Style::default().fg(Color::DarkGray),
        ))
        .block(block);
        frame.render_widget(empty, area);
        return;
    }

    let visible_height = inner.height as usize;
    let fitted = tail_lines(content, visible_height);
    let paragraph = Paragraph::new(fitted).block(block);
    frame.render_widget(paragraph, area);
}

fn render_footer(frame: &mut Frame, area: Rect, state: &DashboardState) {
    let keys_hint = match state.mode() {
        InputMode::Normal => {
            " j/k:move  Enter/a:attach  s:reply  n:new  K:kill  d:rm  r:refresh  ?:help  q:quit"
        }
        InputMode::QuickReply { .. } => " Quick Reply: type text  Enter:send  Esc:cancel",
        InputMode::NewSession { .. } => " New Session: Tab:switch field  Enter:spawn  Esc:cancel",
        InputMode::Help => " Help: Esc / ? / q to close",
    };

    let banner_line = match state.banner() {
        Some(msg) => Line::from(Span::styled(
            format!(" {msg}"),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )),
        None => Line::from(Span::styled(
            " Ready — live Attention Inbox sorted: blocked > error > working > done > idle > exited",
            Style::default().fg(Color::DarkGray),
        )),
    };

    let footer = Paragraph::new(vec![
        Line::from(Span::styled(keys_hint, Style::default().fg(Color::Cyan))),
        banner_line,
    ]);
    frame.render_widget(footer, area);
}

fn render_quick_reply_modal(frame: &mut Frame, area: Rect, state: &DashboardState, buffer: &str) {
    let target_label = state
        .selected_session()
        .map(session_display_name)
        .unwrap_or_else(|| "session".to_owned());
    let popup = centered_rect(64, 7, area);
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .title(format!(" Quick Reply -> {target_label} "))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Yellow));

    let lines = vec![
        Line::from(Span::styled(
            "Send line to session PTY stdin (appends Enter):",
            Style::default().fg(Color::Gray),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled("> ", Style::default().fg(Color::Yellow)),
            Span::styled(
                format!("{buffer}_"),
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "Enter: send   Esc: cancel",
            Style::default().fg(Color::DarkGray),
        )),
    ];

    let modal = Paragraph::new(lines)
        .block(block)
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, popup);
}

fn render_new_session_modal(
    frame: &mut Frame,
    area: Rect,
    name: &str,
    command: &str,
    focus_command: bool,
) {
    let popup = centered_rect(68, 10, area);
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .title(" New Session ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan));

    let name_style = if !focus_command {
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    let cmd_style = if focus_command {
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };

    let name_cursor = if !focus_command { "_" } else { "" };
    let cmd_cursor = if focus_command { "_" } else { "" };

    let lines = vec![
        Line::from(Span::styled(
            "Name (optional):",
            Style::default().fg(Color::DarkGray),
        )),
        Line::from(Span::styled(format!("  > {name}{name_cursor}"), name_style)),
        Line::from(""),
        Line::from(Span::styled(
            "Command (blank defaults to $SHELL):",
            Style::default().fg(Color::DarkGray),
        )),
        Line::from(Span::styled(
            format!("  > {command}{cmd_cursor}"),
            cmd_style,
        )),
        Line::from(""),
        Line::from(Span::styled(
            "Tab: switch field   Enter: spawn   Esc: cancel",
            Style::default().fg(Color::DarkGray),
        )),
    ];

    let modal = Paragraph::new(lines)
        .block(block)
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, popup);
}

fn render_help_modal(frame: &mut Frame, area: Rect) {
    let popup = centered_rect(68, 16, area);
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .title(" wells Dashboard Help ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan));

    let lines = vec![
        Line::from(Span::styled(
            "Navigation & Actions",
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from("  j / Down       Select next session"),
        Line::from("  k / Up         Select previous session"),
        Line::from("  Enter / a      Attach interactively (detach with Ctrl+\\)"),
        Line::from("  s              Send quick reply to selected running session"),
        Line::from("  n              Spawn a new managed session"),
        Line::from("  Shift+K        Kill selected running session"),
        Line::from("  d              Remove selected exited session"),
        Line::from("  r              Refresh session list and preview"),
        Line::from("  ?              Toggle this help overlay"),
        Line::from("  q / Ctrl+C     Quit dashboard"),
        Line::from(""),
        Line::from(Span::styled(
            "Attention Inbox Order: ! blocked > x error > * working > ✓ done > · idle > exit",
            Style::default().fg(Color::Gray),
        )),
    ];

    let modal = Paragraph::new(lines)
        .block(block)
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, popup);
}

fn session_badge(session: &SessionInfo) -> (&'static str, &'static str, Style) {
    if session.process.is_exited() {
        return ("exit", "exited", Style::default().fg(Color::DarkGray));
    }
    match session.status.state {
        AgentState::Blocked => (
            "!",
            "blocked",
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        ),
        AgentState::Error => (
            "x",
            "error",
            Style::default()
                .fg(Color::LightRed)
                .add_modifier(Modifier::BOLD),
        ),
        AgentState::Working => ("*", "working", Style::default().fg(Color::Yellow)),
        AgentState::Done => ("✓", "done", Style::default().fg(Color::Green)),
        AgentState::Idle => ("·", "idle", Style::default().fg(Color::DarkGray)),
    }
}

fn session_display_name(session: &SessionInfo) -> String {
    match &session.name {
        Some(name) if !name.is_empty() => name.clone(),
        _ => {
            let id = session.id.as_str();
            id.chars().take(12).collect()
        }
    }
}

fn format_process_state(process: &ProcessState) -> String {
    match process {
        ProcessState::Starting => "starting".to_owned(),
        ProcessState::Running { pid } => format!("running (pid {pid})"),
        ProcessState::Exited {
            exit_code: Some(code),
            ..
        } => format!("exited (code {code})"),
        ProcessState::Exited {
            signal: Some(sig), ..
        } => format!("exited ({sig})"),
        ProcessState::Exited { .. } => "exited".to_owned(),
    }
}

fn tail_lines(content: &str, max_lines: usize) -> String {
    if max_lines == 0 {
        return String::new();
    }
    let lines: Vec<&str> = content.lines().collect();
    if lines.len() <= max_lines {
        lines.join("\n")
    } else {
        lines[lines.len() - max_lines..].join("\n")
    }
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    if max_chars <= 1 {
        return "…".to_owned();
    }
    let mut out: String = s.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let popup_width = width.min(area.width.saturating_sub(2)).max(1);
    let popup_height = height.min(area.height.saturating_sub(2)).max(1);
    let x = area.x + area.width.saturating_sub(popup_width) / 2;
    let y = area.y + area.height.saturating_sub(popup_height) / 2;
    Rect::new(x, y, popup_width, popup_height)
}

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use wells_protocol::{AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, SessionId};

    use super::*;

    fn render_to_string(state: &DashboardState, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).expect("create TestBackend terminal");
        terminal
            .draw(|frame| render(frame, state))
            .expect("draw dashboard");
        let buf = terminal.backend().buffer();
        let mut lines = Vec::with_capacity(height as usize);
        for y in 0..height {
            let mut row = String::with_capacity(width as usize);
            for x in 0..width {
                row.push_str(buf[(x, y)].symbol());
            }
            lines.push(row);
        }
        lines.join("\n")
    }

    fn sample_session(
        id: &str,
        name: &str,
        process: ProcessState,
        state: AgentState,
        app: Option<&str>,
        message: Option<&str>,
    ) -> SessionInfo {
        SessionInfo {
            id: SessionId::new(id),
            name: Some(name.to_owned()),
            command: vec!["claude".into(), "--print".into()],
            cwd: "/tmp/work".into(),
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            created_at_ms: 100,
            process,
            status: AgentStatus {
                state,
                app: app.map(str::to_owned),
                message: message.map(str::to_owned),
                updated_at_ms: 200,
                attention: None,
            },
            meta: wells_protocol::SessionMeta::default(),
        }
    }

    #[test]
    fn renders_attention_inbox_priority_header_badges_and_preview() {
        let mut state = DashboardState::new("/tmp/wells.sock");
        state.set_sessions(vec![
            sample_session(
                "s-exit",
                "finished-job",
                ProcessState::Exited {
                    exit_code: Some(0),
                    signal: None,
                    exited_at_ms: 300,
                },
                AgentState::Done,
                Some("claude"),
                Some("All done"),
            ),
            sample_session(
                "s-work",
                "builder-agent",
                ProcessState::Running { pid: 102 },
                AgentState::Working,
                Some("codex"),
                Some("Running cargo test"),
            ),
            sample_session(
                "s-blk",
                "approval-agent",
                ProcessState::Running { pid: 101 },
                AgentState::Blocked,
                Some("claude"),
                Some("Approve git push?"),
            ),
        ]);
        state.set_preview(
            SessionId::new("s-blk"),
            "line 1\nREADY: Approve git push?\n".into(),
            2,
            false,
        );

        let screen = render_to_string(&state, 120, 32);

        // Header badges are accurate.
        assert!(screen.contains("wells"));
        assert!(screen.contains("blocked:1"));
        assert!(screen.contains("working:1"));
        assert!(screen.contains("total:3"));
        assert!(screen.contains("/tmp/wells.sock"));

        // Attention Inbox strictly orders blocked above working above exited.
        let pos_blocked = screen.find("approval-agent").expect("blocked rendered");
        let pos_working = screen.find("builder-agent").expect("working rendered");
        let pos_exited = screen.find("finished-job").expect("exited rendered");
        assert!(pos_blocked < pos_working);
        assert!(pos_working < pos_exited);

        // Preview text and metadata are visible.
        assert!(screen.contains("READY: Approve git push?"));
        assert!(screen.contains("running (pid 101)"));
    }

    #[test]
    fn renders_empty_state_cleanly() {
        let state = DashboardState::new("/tmp/empty.sock");
        let screen = render_to_string(&state, 120, 32);

        assert!(screen.contains("Attention Inbox (0)"));
        assert!(screen.contains("No managed sessions yet."));
        assert!(screen.contains("total:0"));
        assert!(screen.contains("No session selected."));
    }

    #[test]
    fn renders_quick_reply_new_session_and_help_modals() {
        let mut state = DashboardState::new("/tmp/modals.sock");
        state.set_sessions(vec![sample_session(
            "s-1",
            "agent-alpha",
            ProcessState::Running { pid: 99 },
            AgentState::Blocked,
            Some("claude"),
            Some("Need answer"),
        )]);

        // 1. QuickReply modal.
        state.handle_key_event(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));
        for ch in "approved".chars() {
            state.handle_key_event(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        let reply_screen = render_to_string(&state, 120, 32);
        assert!(reply_screen.contains("Quick Reply -> agent-alpha"));
        assert!(reply_screen.contains("> approved_"));

        // 2. NewSession modal.
        state.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        state.handle_key_event(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
        for ch in "worker-2".chars() {
            state.handle_key_event(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        state.handle_key_event(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        for ch in "zsh".chars() {
            state.handle_key_event(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        let new_screen = render_to_string(&state, 120, 32);
        assert!(new_screen.contains("New Session"));
        assert!(new_screen.contains("worker-2"));
        assert!(new_screen.contains("> zsh_"));

        // 3. Help modal.
        state.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        state.handle_key_event(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
        let help_screen = render_to_string(&state, 120, 32);
        assert!(help_screen.contains("wells Dashboard Help"));
        assert!(help_screen.contains("Attach interactively"));
    }
}
