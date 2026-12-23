//! Pure `ratatui` rendering for the `wells` Cross-Agent Team Dashboard.

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use wells_protocol::{AgentState, ProcessState, SessionInfo, TeamRole};

use crate::state::{
    DashboardState, HistoryOverlayState, HistoryTab, InputMode, TreeRow, attention_since_ms,
    format_wait_duration, session_needs_you,
};

/// Parses a `#RRGGBB` (or `RRGGBB`) hex string into a [`ratatui::style::Color::Rgb`].
pub fn parse_hex_color(hex: &str) -> Option<Color> {
    let trimmed = hex.trim();
    let raw = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if raw.len() != 6 || !raw.is_ascii() {
        return None;
    }
    let r = u8::from_str_radix(&raw[0..2], 16).ok()?;
    let g = u8::from_str_radix(&raw[2..4], 16).ok()?;
    let b = u8::from_str_radix(&raw[4..6], 16).ok()?;
    Some(Color::Rgb(r, g, b))
}

fn accent_color(hex: &str) -> Color {
    parse_hex_color(hex).unwrap_or(Color::Cyan)
}

/// Renders the entire `wells` dashboard frame from pure [`DashboardState`].
pub fn render(frame: &mut Frame, state: &DashboardState) {
    let area = frame.area();
    if area.width == 0 || area.height == 0 {
        return;
    }

    let needs_you = state.needs_you_sessions();
    let show_needs_strip = !needs_you.is_empty() && area.height >= 10;

    let (header_area, needs_area, main_area, footer_area) = if show_needs_strip {
        let strip_height = if area.height >= 16 { 3 } else { 1 };
        let vertical = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),
                Constraint::Length(strip_height),
                Constraint::Min(4),
                Constraint::Length(2),
            ])
            .split(area);
        (vertical[0], Some(vertical[1]), vertical[2], vertical[3])
    } else {
        let vertical = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),
                Constraint::Min(4),
                Constraint::Length(2),
            ])
            .split(area);
        (vertical[0], None, vertical[1], vertical[2])
    };

    render_header(frame, header_area, state);
    if let Some(strip_rect) = needs_area {
        render_needs_you_strip(frame, strip_rect, state, &needs_you);
    }
    render_main(frame, main_area, state);
    render_footer(frame, footer_area, state);

    match state.mode() {
        InputMode::Normal => {}
        InputMode::QuickReply {
            target,
            buffer,
            choices,
        } => render_quick_reply_modal(frame, area, state, target, buffer, choices),
        InputMode::NewSession {
            name,
            command,
            focus_command,
        } => render_new_session_modal(frame, area, name, command, *focus_command),
        InputMode::History(overlay) => render_history_modal(frame, area, state, overlay),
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

    if state.inspector_open() {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(
            "[Inspector:ON]",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ));
    }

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

fn render_needs_you_strip(
    frame: &mut Frame,
    area: Rect,
    state: &DashboardState,
    needs_you: &[&SessionInfo],
) {
    let Some(oldest) = needs_you.first().copied() else {
        return;
    };
    let badge = state.agent_badge_for(oldest);
    let wait_ms = state.now_ms().saturating_sub(attention_since_ms(oldest));
    let wait_str = format_wait_duration(wait_ms);
    let label = session_display_name(oldest);
    let team_label = oldest
        .meta
        .team_name
        .as_deref()
        .or(oldest.meta.team_id.as_deref());
    let reason = oldest
        .status
        .attention
        .as_ref()
        .and_then(|a| a.reason.as_deref())
        .or(oldest.status.message.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Waiting for input");
    let inferred = oldest.status.attention.as_ref().is_some_and(|a| a.inferred);
    let choices = oldest
        .status
        .attention
        .as_ref()
        .map(|a| a.choices.as_slice())
        .unwrap_or(&[]);

    let mut spans = vec![
        Span::styled(
            format!(" NEEDS YOU ({}) ", needs_you.len()),
            Style::default()
                .fg(Color::White)
                .bg(Color::Red)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(
            badge.icon_glyph,
            Style::default()
                .fg(accent_color(&badge.accent_hex))
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(
            label,
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
    ];

    if let Some(team) = team_label {
        spans.push(Span::styled(
            format!(" [{team}]"),
            Style::default().fg(Color::Cyan),
        ));
    }

    spans.push(Span::styled(
        format!(" ({wait_str})"),
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
    ));

    if inferred {
        spans.push(Span::styled(
            " [inferred]",
            Style::default().fg(Color::Magenta),
        ));
    }

    spans.push(Span::raw(": "));
    spans.push(Span::styled(
        truncate_str(reason, area.width.saturating_sub(42).max(16) as usize),
        Style::default().fg(Color::White),
    ));

    if !choices.is_empty() {
        spans.push(Span::raw("  "));
        for (idx, choice) in choices.iter().take(5).enumerate() {
            spans.push(Span::styled(
                format!("[{}:{}] ", idx + 1, choice),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ));
        }
    }

    spans.push(Span::styled(
        "  (r:reply)",
        Style::default().fg(Color::Cyan),
    ));

    if area.height >= 3 {
        let strip = Paragraph::new(Line::from(spans)).block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Red)),
        );
        frame.render_widget(strip, area);
    } else {
        let strip = Paragraph::new(Line::from(spans));
        frame.render_widget(strip, area);
    }
}

fn render_main(frame: &mut Frame, area: Rect, state: &DashboardState) {
    if state.inspector_open() {
        if area.width >= 90 {
            let panes = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([
                    Constraint::Percentage(28),
                    Constraint::Percentage(42),
                    Constraint::Percentage(30),
                ])
                .split(area);
            render_team_tree_sidebar(frame, panes[0], state);
            render_detail_pane(frame, panes[1], state);
            render_inspector_panel(frame, panes[2], state);
        } else if area.width >= 60 {
            let panes = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([
                    Constraint::Percentage(30),
                    Constraint::Percentage(35),
                    Constraint::Percentage(35),
                ])
                .split(area);
            render_team_tree_sidebar(frame, panes[0], state);
            render_detail_pane(frame, panes[1], state);
            render_inspector_panel(frame, panes[2], state);
        } else {
            // Compact narrow terminal fallback: stack Preview and Inspector on the right.
            let panes = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(38), Constraint::Percentage(62)])
                .split(area);
            render_team_tree_sidebar(frame, panes[0], state);
            let right = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(panes[1]);
            render_terminal_preview(frame, right[0], state);
            render_inspector_panel(frame, right[1], state);
        }
    } else {
        let panes = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(34), Constraint::Percentage(66)])
            .split(area);

        render_team_tree_sidebar(frame, panes[0], state);
        render_detail_pane(frame, panes[1], state);
    }
}

fn render_team_tree_sidebar(frame: &mut Frame, area: Rect, state: &DashboardState) {
    let title = format!(" Team Tree ({}) ", state.sessions().len());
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
                "or 'H' to revive from history.",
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
        .tree_rows()
        .iter()
        .map(|row| build_tree_row_item(state, row, max_snippet))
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
    list_state.select(state.selected_tree_row_index());
    frame.render_stateful_widget(list, area, &mut list_state);
}

fn build_tree_row_item(
    state: &DashboardState,
    row: &TreeRow,
    max_snippet: usize,
) -> ListItem<'static> {
    match row {
        TreeRow::TeamHeader {
            team_name,
            needs_you_count,
            running_count,
            total_count,
            ..
        } => {
            let mut spans = vec![Span::styled(
                format!("◆ TEAM: {team_name}"),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            )];
            spans.push(Span::styled(
                format!(" ({running_count}/{total_count})"),
                Style::default().fg(Color::DarkGray),
            ));
            if *needs_you_count > 0 {
                spans.push(Span::styled(
                    format!(" [!{needs_you_count}]"),
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                ));
            }
            ListItem::new(Line::from(spans))
        }
        TreeRow::SoloHeader {
            needs_you_count,
            running_count,
            total_count,
        } => {
            let mut spans = vec![Span::styled(
                "◇ Solo Sessions".to_owned(),
                Style::default()
                    .fg(Color::Gray)
                    .add_modifier(Modifier::BOLD),
            )];
            spans.push(Span::styled(
                format!(" ({running_count}/{total_count})"),
                Style::default().fg(Color::DarkGray),
            ));
            if *needs_you_count > 0 {
                spans.push(Span::styled(
                    format!(" [!{needs_you_count}]"),
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                ));
            }
            ListItem::new(Line::from(spans))
        }
        TreeRow::Session {
            session_id,
            is_lead,
            tree_prefix,
            ..
        } => {
            let Some(session) = state.session_by_id(session_id) else {
                return ListItem::new(Line::from(session_id.as_str().to_owned()));
            };
            build_session_tree_item(state, session, *is_lead, tree_prefix, max_snippet)
        }
    }
}

fn build_session_tree_item(
    state: &DashboardState,
    session: &SessionInfo,
    is_lead: bool,
    tree_prefix: &str,
    max_snippet: usize,
) -> ListItem<'static> {
    let (status_icon, state_label, badge_style) = session_badge(session);
    let agent = state.agent_badge_for(session);
    let label = session_display_name(session);

    let mut primary_spans = Vec::new();
    if !tree_prefix.is_empty() {
        primary_spans.push(Span::styled(
            tree_prefix.to_owned(),
            Style::default().fg(Color::DarkGray),
        ));
    }
    if is_lead {
        primary_spans.push(Span::styled(
            "👑 LEAD ",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ));
    }
    primary_spans.push(Span::styled(
        format!("{} ", agent.icon_glyph),
        Style::default()
            .fg(accent_color(&agent.accent_hex))
            .add_modifier(Modifier::BOLD),
    ));
    primary_spans.push(Span::styled(format!("{status_icon} "), badge_style));
    primary_spans.push(Span::styled(
        label,
        Style::default().add_modifier(Modifier::BOLD),
    ));
    primary_spans.push(Span::styled(format!(" [{state_label}]"), badge_style));

    if session_needs_you(session) {
        let wait_ms = state.now_ms().saturating_sub(attention_since_ms(session));
        primary_spans.push(Span::styled(
            format!(" {}", format_wait_duration(wait_ms)),
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        ));
    }

    let mut lines = vec![Line::from(primary_spans)];
    let detail_msg = session
        .status
        .attention
        .as_ref()
        .and_then(|a| a.reason.as_deref())
        .or(session.status.message.as_deref())
        .or(session.meta.task_summary.as_deref());

    if let Some(msg) = detail_msg
        && !msg.trim().is_empty()
    {
        let indent = " ".repeat(tree_prefix.chars().count() + 2);
        let snippet = truncate_str(msg.trim(), max_snippet.max(12));
        lines.push(Line::from(Span::styled(
            format!("{indent}{snippet}"),
            Style::default().fg(Color::Gray),
        )));
    }

    ListItem::new(lines)
}

fn render_detail_pane(frame: &mut Frame, area: Rect, state: &DashboardState) {
    let strip_height = if area.height >= 10 { 5 } else { 3 };
    let right = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(strip_height), Constraint::Min(2)])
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
            "No session selected. Press 'n' to spawn a session, 'H' for history, or '?' for help.",
            Style::default().fg(Color::DarkGray),
        ))
        .block(block);
        frame.render_widget(placeholder, area);
        return;
    };

    let (icon, state_label, badge_style) = session_badge(session);
    let agent = state.agent_badge_for(session);
    let name_display = session.name.as_deref().unwrap_or("-");
    let msg_display = session
        .status
        .attention
        .as_ref()
        .and_then(|a| a.reason.as_deref())
        .or(session.status.message.as_deref())
        .unwrap_or("-");
    let process_display = format_process_state(&session.process);
    let command_display = if session.command.is_empty() {
        "$SHELL".to_owned()
    } else {
        session.command.join(" ")
    };

    let lines = vec![
        Line::from(vec![
            Span::styled(
                format!("{} ", agent.icon_glyph),
                Style::default()
                    .fg(accent_color(&agent.accent_hex))
                    .add_modifier(Modifier::BOLD),
            ),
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
            Span::styled("Agent: ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                format!("{} ({})", agent.display_name, agent.kind),
                Style::default().fg(accent_color(&agent.accent_hex)),
            ),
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

fn render_inspector_panel(frame: &mut Frame, area: Rect, state: &DashboardState) {
    let block = Block::default()
        .title(" Agent Inspector (i) ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Magenta));

    let Some(session) = state.selected_session() else {
        let empty = Paragraph::new(Span::styled(
            "No session selected.",
            Style::default().fg(Color::DarkGray),
        ))
        .block(block);
        frame.render_widget(empty, area);
        return;
    };

    let lines = build_inspector_lines(state, session);
    let panel = Paragraph::new(lines)
        .block(block)
        .wrap(Wrap { trim: false });
    frame.render_widget(panel, area);
}

/// Pure helper producing the styled lines rendered in the Agent Inspector Panel.
pub fn build_inspector_lines(state: &DashboardState, session: &SessionInfo) -> Vec<Line<'static>> {
    let agent = state.agent_badge_for(session);
    let agent_color = accent_color(&agent.accent_hex);

    let role_badge = match session.meta.role {
        TeamRole::Lead => Span::styled(
            "👑 LEAD",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
        TeamRole::Worker => Span::styled(
            "WORKER",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        TeamRole::Solo => Span::styled("SOLO", Style::default().fg(Color::Gray)),
    };

    let team_display = match (
        session.meta.team_name.as_deref(),
        session.meta.team_id.as_deref(),
    ) {
        (Some(name), Some(id)) if name != id => format!("{name} ({id})"),
        (Some(name), _) => name.to_owned(),
        (None, Some(id)) => id.to_owned(),
        (None, None) => "(none)".to_owned(),
    };

    let parent_display = match session.meta.parent_session_id.as_ref() {
        Some(pid) => match state.session_by_id(pid) {
            Some(parent) => format!("{} ({})", session_display_name(parent), pid),
            None => pid.to_string(),
        },
        None => "-".to_owned(),
    };

    let hash_display = session
        .meta
        .agent_session_hash
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .unwrap_or("(not captured yet)");

    let (resume_argv, used_native_hash) = state.resume_command_for(session);
    let resume_str = if resume_argv.is_empty() {
        "-".to_owned()
    } else if used_native_hash {
        resume_argv.join(" ")
    } else {
        format!("{} (fallback)", resume_argv.join(" "))
    };

    let git_dir = DashboardState::effective_git_dir(session);
    let git_display = match state.git_summary_for(git_dir) {
        Some(summary) => summary.display_label(),
        None => "(loading...)".to_owned(),
    };

    let mut lines = vec![
        Line::from(vec![
            Span::styled("Agent: ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                format!("{} {} ", agent.icon_glyph, agent.display_name),
                Style::default()
                    .fg(agent_color)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("({})", agent.kind),
                Style::default().fg(Color::DarkGray),
            ),
        ]),
        Line::from(vec![
            Span::styled("Role:  ", Style::default().fg(Color::DarkGray)),
            role_badge,
            Span::raw("  "),
            Span::styled("Team: ", Style::default().fg(Color::DarkGray)),
            Span::styled(team_display, Style::default().fg(Color::White)),
        ]),
        Line::from(vec![
            Span::styled("Parent: ", Style::default().fg(Color::DarkGray)),
            Span::raw(parent_display),
        ]),
    ];

    if let Some(task) = session
        .meta
        .task_summary
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        lines.push(Line::from(vec![
            Span::styled("Task:  ", Style::default().fg(Color::DarkGray)),
            Span::styled(task.to_owned(), Style::default().fg(Color::White)),
        ]));
    }

    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled("Session Hash: ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            hash_display.to_owned(),
            if session.meta.agent_session_hash.is_some() {
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::DarkGray)
            },
        ),
    ]));
    lines.push(Line::from(Span::styled(
        "Resume Cmd:",
        Style::default().fg(Color::DarkGray),
    )));
    lines.push(Line::from(Span::styled(
        format!("  {resume_str}"),
        Style::default().fg(Color::Cyan),
    )));

    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled("Cwd: ", Style::default().fg(Color::DarkGray)),
        Span::raw(session.cwd.clone()),
    ]));
    if let Some(wt) = session
        .meta
        .worktree_path
        .as_deref()
        .map(str::trim)
        .filter(|w| !w.is_empty())
    {
        lines.push(Line::from(vec![
            Span::styled("Worktree: ", Style::default().fg(Color::DarkGray)),
            Span::styled(wt.to_owned(), Style::default().fg(Color::Yellow)),
        ]));
    }
    lines.push(Line::from(vec![
        Span::styled("Git: ", Style::default().fg(Color::DarkGray)),
        Span::styled(git_display, Style::default().fg(Color::Green)),
    ]));

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Status Timeline:",
        Style::default()
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    )));

    let timeline_matches = state
        .selected_timeline_session_id()
        .is_some_and(|tid| tid == &session.id);
    let timeline = if timeline_matches {
        state.selected_timeline()
    } else {
        &[]
    };

    if timeline.is_empty() {
        lines.push(Line::from(Span::styled(
            "  (no status transitions yet)",
            Style::default().fg(Color::DarkGray),
        )));
    } else {
        for entry in timeline.iter().rev().take(6) {
            let mut row_spans = vec![
                Span::styled("  • ", Style::default().fg(Color::Cyan)),
                Span::styled(entry.label.clone(), Style::default().fg(Color::White)),
            ];
            if let Some(detail) = entry.detail.as_deref() {
                row_spans.push(Span::styled(
                    format!(" — {}", truncate_str(detail, 36)),
                    Style::default().fg(Color::Gray),
                ));
            }
            lines.push(Line::from(row_spans));
        }
    }

    lines
}

fn render_footer(frame: &mut Frame, area: Rect, state: &DashboardState) {
    let keys_hint = match state.mode() {
        InputMode::Normal => {
            " j/k:move  1-9/Tab:jump  Enter/a:attach  r:quick-reply  i:inspector  H:history  n:new  K:kill  d:rm  R:refresh  ?:help  q:quit"
        }
        InputMode::QuickReply { choices, .. } => {
            if choices.is_empty() {
                " Quick Reply: type text  Enter:send  Esc:cancel"
            } else {
                " Quick Reply: 1-9:pick choice  or type text + Enter:send  Esc:cancel"
            }
        }
        InputMode::NewSession { .. } => " New Session: Tab:switch field  Enter:spawn  Esc:cancel",
        InputMode::History(overlay) => {
            if overlay.filter_focused {
                " History (filter): type to search  ↑/↓:move  Tab:Sessions/Teams  Enter:revive  Esc:done filter"
            } else {
                " History: /:filter  j/k or ↑/↓:move  Tab:Sessions/Teams  Enter:revive  Esc:close"
            }
        }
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
            " Ready — Team Tree prioritized by Needs You; press 'r' to quick-reply, 'i' for Inspector, 'H' for History",
            Style::default().fg(Color::DarkGray),
        )),
    };

    let footer = Paragraph::new(vec![
        Line::from(Span::styled(keys_hint, Style::default().fg(Color::Cyan))),
        banner_line,
    ]);
    frame.render_widget(footer, area);
}

fn render_quick_reply_modal(
    frame: &mut Frame,
    area: Rect,
    state: &DashboardState,
    target: &wells_protocol::SessionId,
    buffer: &str,
    choices: &[String],
) {
    let target_session = state.session_by_id(target);
    let target_label = target_session
        .map(session_display_name)
        .unwrap_or_else(|| target.to_string());
    let badge = target_session.map(|s| state.agent_badge_for(s));
    let reason = target_session.and_then(|s| {
        s.status
            .attention
            .as_ref()
            .and_then(|a| a.reason.as_deref())
            .or(s.status.message.as_deref())
    });
    let inferred =
        target_session.is_some_and(|s| s.status.attention.as_ref().is_some_and(|a| a.inferred));

    let popup_height = if choices.is_empty() { 9 } else { 11 };
    let popup = centered_rect(70, popup_height, area);
    frame.render_widget(Clear, popup);

    let title = match badge {
        Some(b) => format!(" Quick Reply -> {} {target_label} ", b.icon_glyph),
        None => format!(" Quick Reply -> {target_label} "),
    };

    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Yellow));

    let mut lines = Vec::new();
    if let Some(reason_text) = reason.map(str::trim).filter(|s| !s.is_empty()) {
        let mut r_spans = vec![
            Span::styled(
                "Needs You: ",
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            ),
            Span::raw(reason_text.to_owned()),
        ];
        if inferred {
            r_spans.push(Span::styled(
                " [inferred]",
                Style::default().fg(Color::Magenta),
            ));
        }
        lines.push(Line::from(r_spans));
    } else {
        lines.push(Line::from(Span::styled(
            "Send quick reply to session PTY stdin (clears Needs You):",
            Style::default().fg(Color::Gray),
        )));
    }

    if !choices.is_empty() {
        let mut choice_spans = vec![Span::styled(
            "Choices: ",
            Style::default().fg(Color::DarkGray),
        )];
        for (idx, choice) in choices.iter().take(9).enumerate() {
            choice_spans.push(Span::styled(
                format!("[{}] {choice}  ", idx + 1),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        lines.push(Line::from(choice_spans));
    }

    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled("> ", Style::default().fg(Color::Yellow)),
        Span::styled(
            format!("{buffer}_"),
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
    ]));
    lines.push(Line::from(""));
    let hint = if choices.is_empty() {
        "Enter: send   Esc: cancel"
    } else {
        "1-9: pick choice immediately   Enter: send free-text   Esc: cancel"
    };
    lines.push(Line::from(Span::styled(
        hint,
        Style::default().fg(Color::DarkGray),
    )));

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

fn render_history_modal(
    frame: &mut Frame,
    area: Rect,
    state: &DashboardState,
    overlay: &HistoryOverlayState,
) {
    let width = area.width.saturating_sub(6).clamp(24, 96);
    let height = area.height.saturating_sub(4).clamp(10, 26);
    let popup = centered_rect(width, height, area);
    frame.render_widget(Clear, popup);

    let outer = Block::default()
        .title(" History & Revive (H) ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan));
    let inner = outer.inner(popup);
    frame.render_widget(outer, popup);

    if inner.height < 4 || inner.width < 10 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(2),
            Constraint::Length(1),
        ])
        .split(inner);

    // Tab strip.
    let sessions_count = state.filtered_history_sessions(&overlay.query).len();
    let teams_count = state.filtered_history_teams(&overlay.query).len();
    let active_tab_style = Style::default()
        .fg(Color::Black)
        .bg(Color::Cyan)
        .add_modifier(Modifier::BOLD);
    let inactive_tab_style = Style::default().fg(Color::Gray);

    let tabs_line = Line::from(vec![
        Span::styled(
            format!(" Sessions ({sessions_count}) "),
            if overlay.tab == HistoryTab::Sessions {
                active_tab_style
            } else {
                inactive_tab_style
            },
        ),
        Span::raw("  "),
        Span::styled(
            format!(" Teams ({teams_count}) "),
            if overlay.tab == HistoryTab::Teams {
                active_tab_style
            } else {
                inactive_tab_style
            },
        ),
        Span::styled("   (Tab: switch)", Style::default().fg(Color::DarkGray)),
    ]);
    frame.render_widget(Paragraph::new(tabs_line), chunks[0]);

    // Filter line.
    let cursor = if overlay.filter_focused { "_" } else { "" };
    let filter_line = Line::from(vec![
        Span::styled(
            "Filter: ",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("{}{cursor}", overlay.query),
            Style::default().fg(Color::White),
        ),
    ]);
    frame.render_widget(Paragraph::new(filter_line), chunks[1]);

    // List body.
    match overlay.tab {
        HistoryTab::Sessions => {
            let filtered = state.filtered_history_sessions(&overlay.query);
            if filtered.is_empty() {
                let empty = Paragraph::new(Span::styled(
                    "No matching historical sessions found.",
                    Style::default().fg(Color::DarkGray),
                ));
                frame.render_widget(empty, chunks[2]);
            } else {
                let items: Vec<ListItem> = filtered
                    .iter()
                    .map(|rec| {
                        let badge = state
                            .agent_badge_from_parts(rec.meta.agent_kind.as_ref(), &rec.command);
                        let label = rec
                            .name
                            .as_deref()
                            .filter(|n| !n.is_empty())
                            .unwrap_or(rec.id.as_str());
                        let mut spans = vec![
                            Span::styled(
                                format!("{} ", badge.icon_glyph),
                                Style::default()
                                    .fg(accent_color(&badge.accent_hex))
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                label.to_owned(),
                                Style::default().add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                format!(" [{}]", badge.kind),
                                Style::default().fg(accent_color(&badge.accent_hex)),
                            ),
                        ];
                        if let Some(team) = rec
                            .meta
                            .team_name
                            .as_deref()
                            .or(rec.meta.team_id.as_deref())
                        {
                            spans.push(Span::styled(
                                format!(" team:{team}"),
                                Style::default().fg(Color::Cyan),
                            ));
                        }
                        if rec.meta.agent_session_hash.is_some() {
                            spans.push(Span::styled(" [hash]", Style::default().fg(Color::Green)));
                        }
                        spans.push(Span::styled(
                            format!("  {}", truncate_str(&rec.cwd, 32)),
                            Style::default().fg(Color::DarkGray),
                        ));
                        ListItem::new(Line::from(spans))
                    })
                    .collect();

                let list = List::new(items)
                    .highlight_style(
                        Style::default()
                            .bg(Color::DarkGray)
                            .fg(Color::White)
                            .add_modifier(Modifier::BOLD),
                    )
                    .highlight_symbol("▸ ");
                let mut list_state = ListState::default();
                list_state.select(Some(overlay.selected.min(filtered.len() - 1)));
                frame.render_stateful_widget(list, chunks[2], &mut list_state);
            }
        }
        HistoryTab::Teams => {
            let filtered = state.filtered_history_teams(&overlay.query);
            if filtered.is_empty() {
                let empty = Paragraph::new(Span::styled(
                    "No matching historical teams found.",
                    Style::default().fg(Color::DarkGray),
                ));
                frame.render_widget(empty, chunks[2]);
            } else {
                let items: Vec<ListItem> = filtered
                    .iter()
                    .map(|team| {
                        let mut spans = vec![
                            Span::styled(
                                "◆ ",
                                Style::default()
                                    .fg(Color::Cyan)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                team.name.clone(),
                                Style::default().add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                format!(" ({})", team.team_id),
                                Style::default().fg(Color::DarkGray),
                            ),
                            Span::styled(
                                format!("  {} member(s)", team.member_session_ids.len()),
                                Style::default().fg(Color::Yellow),
                            ),
                        ];
                        if team.is_archived() {
                            spans.push(Span::styled(
                                " [archived]",
                                Style::default().fg(Color::DarkGray),
                            ));
                        }
                        spans.push(Span::styled(
                            format!("  {}", truncate_str(&team.cwd, 28)),
                            Style::default().fg(Color::DarkGray),
                        ));
                        ListItem::new(Line::from(spans))
                    })
                    .collect();

                let list = List::new(items)
                    .highlight_style(
                        Style::default()
                            .bg(Color::DarkGray)
                            .fg(Color::White)
                            .add_modifier(Modifier::BOLD),
                    )
                    .highlight_symbol("▸ ");
                let mut list_state = ListState::default();
                list_state.select(Some(overlay.selected.min(filtered.len() - 1)));
                frame.render_stateful_widget(list, chunks[2], &mut list_state);
            }
        }
    }

    let hint = Paragraph::new(Span::styled(
        "Enter: revive selected   Tab: Sessions/Teams   /: filter   Esc: close",
        Style::default().fg(Color::DarkGray),
    ));
    frame.render_widget(hint, chunks[3]);
}

fn render_help_modal(frame: &mut Frame, area: Rect) {
    let popup = centered_rect(72, 20, area);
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
        Line::from("  j / Down       Select next session (skips team headers)"),
        Line::from("  k / Up         Select previous session"),
        Line::from("  1..9 / Tab     Jump to slot 1..9 or cycle sessions"),
        Line::from("  Enter / a      Attach interactively (detach with Ctrl+\\)"),
        Line::from("  r              Quick Reply (targets Needs You or selected)"),
        Line::from("  s              Quick Reply to selected running session"),
        Line::from("  i              Toggle right-side Agent Inspector Panel"),
        Line::from("  H (Shift+H)    Open History & Revive overlay (Sessions / Teams)"),
        Line::from("  n              Spawn a new managed session"),
        Line::from("  Shift+K        Kill selected running session"),
        Line::from("  d              Remove selected exited session"),
        Line::from("  R / F5         Refresh session list, preview, and inspector"),
        Line::from("  ?              Toggle this help overlay"),
        Line::from("  q / Ctrl+C     Quit dashboard"),
        Line::from(""),
        Line::from(Span::styled(
            "Teams with Needs You members sort first; Lead appears above workers.",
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
    if session_needs_you(session) {
        return (
            "!",
            "blocked",
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        );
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
    use wells_core::{SESSION_RECORD_SCHEMA_VERSION, SessionRecord, TeamRecord};
    use wells_protocol::{
        AgentKind, AgentStatus, AttentionInfo, DEFAULT_COLS, DEFAULT_ROWS, SessionId, SessionMeta,
    };

    use super::*;
    use crate::state::{GitSummary, TimelineEntry};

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
            address: None,
            name: Some(name.to_owned()),
            labels: std::collections::BTreeMap::new(),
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
            meta: SessionMeta::default(),
        }
    }

    #[test]
    fn parse_hex_color_handles_valid_and_invalid_inputs() {
        assert_eq!(
            parse_hex_color("#D97757"),
            Some(Color::Rgb(0xD9, 0x77, 0x57))
        );
        assert_eq!(
            parse_hex_color("10a37f"),
            Some(Color::Rgb(0x10, 0xA3, 0x7F))
        );
        assert_eq!(parse_hex_color("#XYZ"), None);
        assert_eq!(parse_hex_color(""), None);
    }

    #[test]
    fn renders_attention_inbox_priority_header_badges_and_preview() {
        let mut state = DashboardState::new("/tmp/wells.sock");
        state.set_now_ms(12_200);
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

        assert!(screen.contains("wells"));
        assert!(screen.contains("blocked:1"));
        assert!(screen.contains("working:1"));
        assert!(screen.contains("total:3"));
        assert!(screen.contains("/tmp/wells.sock"));
        assert!(screen.contains("NEEDS YOU (1)"));
        assert!(screen.contains("12s"));

        let pos_blocked = screen.find("approval-agent").expect("blocked rendered");
        let pos_working = screen.find("builder-agent").expect("working rendered");
        let pos_exited = screen.find("finished-job").expect("exited rendered");
        assert!(pos_blocked < pos_working);
        assert!(pos_working < pos_exited);

        assert!(screen.contains("READY: Approve git push?"));
        assert!(screen.contains("running (pid 101)"));
    }

    #[test]
    fn renders_empty_state_cleanly() {
        let state = DashboardState::new("/tmp/empty.sock");
        let screen = render_to_string(&state, 120, 32);

        assert!(screen.contains("Team Tree (0)"));
        assert!(screen.contains("No managed sessions yet."));
        assert!(screen.contains("total:0"));
        assert!(screen.contains("No session selected."));
    }

    #[test]
    fn renders_team_tree_needs_you_strip_inspector_panel_quick_reply_and_history_overlay() {
        let mut state = DashboardState::new("/tmp/team.sock");
        state.set_now_ms(65_000);

        let mut lead = sample_session(
            "s-lead",
            "lead-agy",
            ProcessState::Running { pid: 101 },
            AgentState::Working,
            Some("agy"),
            Some("Coordinating team"),
        );
        lead.command = vec!["agy".into()];
        lead.cwd = "/repo/main".into();
        lead.meta = SessionMeta {
            agent_kind: Some(AgentKind::Agy),
            team_id: Some("team-core".into()),
            team_name: Some("Core".into()),
            role: TeamRole::Lead,
            agent_session_hash: Some("agy-hash-9999".into()),
            task_summary: Some("Ship F19".into()),
            ..SessionMeta::default()
        };

        let mut worker = sample_session(
            "s-worker",
            "worker-codex",
            ProcessState::Running { pid: 102 },
            AgentState::Blocked,
            Some("codex"),
            Some("Approve migration?"),
        );
        worker.command = vec!["codex".into()];
        worker.cwd = "/repo/wt".into();
        worker.status.attention = Some(AttentionInfo {
            reason: Some("Approve migration?".into()),
            choices: vec!["y".into(), "n".into()],
            since_ms: 20_000,
            inferred: true,
        });
        worker.meta = SessionMeta {
            agent_kind: Some(AgentKind::Codex),
            team_id: Some("team-core".into()),
            team_name: Some("Core".into()),
            role: TeamRole::Worker,
            parent_session_id: Some(SessionId::new("s-lead")),
            worktree_path: Some("/repo/.worktrees/core-codex".into()),
            ..SessionMeta::default()
        };

        state.set_sessions(vec![lead, worker]);
        state.set_git_summary(
            "/repo/main",
            GitSummary {
                branch: Some("feat/f19".into()),
                dirty_count: 2,
                is_repo: true,
            },
        );
        state.set_selected_timeline(
            SessionId::new("s-lead"),
            vec![
                TimelineEntry {
                    timestamp_ms: 100,
                    label: "spawned".into(),
                    detail: Some("pid 101".into()),
                },
                TimelineEntry {
                    timestamp_ms: 200,
                    label: "idle -> working (agy)".into(),
                    detail: Some("Coordinating team".into()),
                },
            ],
        );

        // 1. Dashboard with Team Tree + Needs You Strip + Inspector Panel open.
        state.handle_key_event(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));
        let screen = render_to_string(&state, 140, 34);
        assert!(screen.contains("TEAM: Core"));
        assert!(screen.contains("LEAD"));
        assert!(screen.contains("└─"));
        assert!(screen.contains("NEEDS YOU (1)"));
        assert!(screen.contains("[inferred]"));
        assert!(screen.contains("[1:y]"));
        assert!(screen.contains("Agent Inspector (i)"));
        assert!(screen.contains("agy-hash-9999"));
        assert!(screen.contains("agy --resume agy-hash-9999"));
        assert!(screen.contains("feat/f19 (2 dirty)"));
        assert!(screen.contains("idle -> working (agy)"));

        // Compact terminal smoke test (must never panic).
        let _compact = render_to_string(&state, 50, 14);
        let _tiny = render_to_string(&state, 20, 8);
        let _zero = render_to_string(&state, 0, 0);

        // 2. Quick Reply modal targeting Needs You worker with choices.
        state.handle_key_event(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
        let reply_screen = render_to_string(&state, 120, 32);
        assert!(reply_screen.contains("Quick Reply ->"));
        assert!(reply_screen.contains("worker-codex"));
        assert!(reply_screen.contains("[1] y"));
        assert!(reply_screen.contains("[2] n"));
        state.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));

        // 3. History & Revive Overlay (Sessions + Teams tabs).
        state.handle_key_event(KeyEvent::new(KeyCode::Char('H'), KeyModifiers::SHIFT));
        state.set_history_data(
            vec![SessionRecord {
                schema_version: SESSION_RECORD_SCHEMA_VERSION,
                id: SessionId::new("s-old-1"),
                address: None,
                name: Some("past-claude".into()),
                labels: std::collections::BTreeMap::new(),
                command: vec!["claude".into()],
                cwd: "/repo/old".into(),
                daemon_pid: None,
                created_at_ms: 1000,
                process: ProcessState::Exited {
                    exit_code: Some(0),
                    signal: None,
                    exited_at_ms: 1200,
                },
                status: AgentStatus::default(),
                meta: SessionMeta {
                    agent_kind: Some(AgentKind::Claude),
                    agent_session_hash: Some("hash-old-1".into()),
                    ..SessionMeta::default()
                },
                last_resume_command: None,
                removed_at_ms: None,
                auto_title: None,
                events: Vec::new(),
                dropped_events: 0,
            }],
            vec![TeamRecord {
                schema_version: 1,
                team_id: "team-old-1".into(),
                name: "Old Squad".into(),
                lead_session_id: Some(SessionId::new("s-old-1")),
                member_session_ids: vec![SessionId::new("s-old-1")],
                cwd: "/repo/old".into(),
                created_at_ms: 1000,
                archived_at_ms: None,
                notes: None,
            }],
        );
        let hist_sessions = render_to_string(&state, 120, 32);
        assert!(hist_sessions.contains("History & Revive (H)"));
        assert!(hist_sessions.contains("past-claude"));
        assert!(hist_sessions.contains("[hash]"));

        // Switch to Teams tab and render on compact size too.
        state.handle_key_event(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        let hist_teams = render_to_string(&state, 80, 20);
        assert!(hist_teams.contains("Old Squad"));
        assert!(hist_teams.contains("1 member(s)"));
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
        assert!(reply_screen.contains("Quick Reply ->"));
        assert!(reply_screen.contains("agent-alpha"));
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
        assert!(help_screen.contains("History & Revive"));
    }

    #[test]
    fn inspector_formatting_covers_missing_hash_loading_git_and_empty_timeline() {
        let mut state = DashboardState::new("/tmp/insp.sock");
        let session = sample_session(
            "s-solo",
            "solo-claude",
            ProcessState::Running { pid: 77 },
            AgentState::Idle,
            Some("claude"),
            None,
        );
        state.set_sessions(vec![session.clone()]);

        let lines = build_inspector_lines(&state, &session);
        let text: String = lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");

        assert!(text.contains("Claude Code (claude)"));
        assert!(text.contains("SOLO"));
        assert!(text.contains("(not captured yet)"));
        assert!(text.contains("(fallback)"));
        assert!(text.contains("(loading...)"));
        assert!(text.contains("(no status transitions yet)"));
    }
}
