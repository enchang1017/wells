//! `wells attention` queue formatting/sorting and `wells reply` quick-reply handler.

use std::fmt::Write as _;
use std::process::ExitCode;

use serde_json::{Map, Value, json};
use wells_core::{DaemonClient, RuntimePaths, now_epoch_ms};
use wells_protocol::{
    AgentKind, AgentState, AttentionInfo, SessionId, SessionInfo, SessionListParams,
    SessionQuickReplyParams, TeamRole,
};

/// Structured attention queue item emitted by `wells attention --json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AttentionItem {
    pub session_id: SessionId,
    pub name: Option<String>,
    pub agent_kind: Option<AgentKind>,
    pub team_id: Option<String>,
    pub team_name: Option<String>,
    pub role: TeamRole,
    pub wait_ms: u64,
    pub attention: Option<AttentionInfo>,
    pub message: Option<String>,
}

impl AttentionItem {
    pub(crate) fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("session_id".to_owned(), json!(self.session_id));
        if let Some(ref name) = self.name {
            obj.insert("name".to_owned(), json!(name));
        }
        if let Some(ref kind) = self.agent_kind {
            obj.insert("agent_kind".to_owned(), json!(kind));
        }
        if let Some(ref team_id) = self.team_id {
            obj.insert("team_id".to_owned(), json!(team_id));
        }
        if let Some(ref team_name) = self.team_name {
            obj.insert("team_name".to_owned(), json!(team_name));
        }
        obj.insert("role".to_owned(), json!(self.role));
        obj.insert("wait_ms".to_owned(), json!(self.wait_ms));
        if let Some(ref attention) = self.attention {
            obj.insert("attention".to_owned(), json!(attention));
        }
        if let Some(ref message) = self.message {
            obj.insert("message".to_owned(), json!(message));
        }
        Value::Object(obj)
    }
}

/// Filters live sessions needing human attention, optionally scopes to `team_filter`,
/// and sorts oldest-waiting first (`since_ms` ascending, falling back to `updated_at_ms`).
pub(crate) fn build_attention_queue(
    sessions: &[SessionInfo],
    team_filter: Option<&str>,
    now_ms: u64,
) -> Vec<AttentionItem> {
    let normalized_team = team_filter
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_ascii_lowercase);

    let mut matched: Vec<(u64, u64, &SessionInfo)> = sessions
        .iter()
        .filter(|s| !s.process.is_exited())
        .filter(|s| s.status.state == AgentState::Blocked || s.status.attention.is_some())
        .filter(|s| match normalized_team.as_deref() {
            None => true,
            Some(needle) => {
                s.meta
                    .team_id
                    .as_deref()
                    .is_some_and(|tid| tid.eq_ignore_ascii_case(needle))
                    || s.meta
                        .team_name
                        .as_deref()
                        .is_some_and(|tname| tname.eq_ignore_ascii_case(needle))
            }
        })
        .map(|s| {
            let since_ms = s
                .status
                .attention
                .as_ref()
                .map(|attn| attn.since_ms)
                .unwrap_or(s.status.updated_at_ms);
            (since_ms, s.created_at_ms, s)
        })
        .collect();

    matched.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.id.cmp(&b.2.id))
    });

    matched
        .into_iter()
        .map(|(since_ms, _, s)| AttentionItem {
            session_id: s.id.clone(),
            name: s.name.clone(),
            agent_kind: s.meta.agent_kind.clone(),
            team_id: s.meta.team_id.clone(),
            team_name: s.meta.team_name.clone(),
            role: s.meta.role,
            wait_ms: now_ms.saturating_sub(since_ms),
            attention: s.status.attention.clone(),
            message: s.status.message.clone(),
        })
        .collect()
}

/// Formats a wait duration in milliseconds into a compact human-readable string
/// (e.g., `12s`, `2m 5s`, `1h 3m`).
pub(crate) fn format_wait_duration(wait_ms: u64) -> String {
    let total_secs = wait_ms / 1_000;
    if total_secs < 60 {
        format!("{total_secs}s")
    } else if total_secs < 3_600 {
        let mins = total_secs / 60;
        let secs = total_secs % 60;
        format!("{mins}m {secs}s")
    } else {
        let hours = total_secs / 3_600;
        let mins = (total_secs % 3_600) / 60;
        format!("{hours}h {mins}m")
    }
}

/// Renders the prioritized `Needs You` queue for terminal display.
pub(crate) fn format_attention_list(items: &[AttentionItem]) -> String {
    if items.is_empty() {
        return "No sessions currently need your attention.\n".to_owned();
    }

    let mut out = String::new();
    let noun = if items.len() == 1 {
        "session"
    } else {
        "sessions"
    };
    let _ = writeln!(out, "NEEDS YOU ({} {noun}, oldest first):", items.len());

    for (idx, item) in items.iter().enumerate() {
        let badge = item
            .agent_kind
            .as_ref()
            .map(AgentKind::as_str)
            .unwrap_or("agent");
        let target_label = match item.name.as_deref() {
            Some(name) => format!("{name} ({})", item.session_id),
            None => item.session_id.to_string(),
        };
        let team_part = match (item.team_name.as_deref(), item.team_id.as_deref()) {
            (Some(tname), _) => format!("  team:{tname} ({})", item.role),
            (None, Some(tid)) => format!("  team:{tid} ({})", item.role),
            (None, None) if !item.role.is_solo() => format!("  ({})", item.role),
            (None, None) => String::new(),
        };
        let wait_str = format_wait_duration(item.wait_ms);
        let inferred_tag = if item.attention.as_ref().is_some_and(|a| a.inferred) {
            " [inferred]"
        } else {
            ""
        };

        let _ = writeln!(
            out,
            "{}. [{badge}] {target_label}{team_part}  waiting {wait_str}{inferred_tag}",
            idx + 1
        );

        let reason = item
            .attention
            .as_ref()
            .and_then(|a| a.reason.as_deref())
            .or(item.message.as_deref());
        if let Some(reason) = reason {
            let _ = writeln!(out, "   reason: {reason}");
        }
        if let Some(attn) = item.attention.as_ref()
            && !attn.choices.is_empty()
        {
            let _ = writeln!(out, "   choices: [{}]", attn.choices.join(", "));
        }
    }

    out
}

pub(crate) async fn handle_attention(
    paths: RuntimePaths,
    team: Option<String>,
    as_json: bool,
) -> ExitCode {
    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let list = match client
        .session_list(&SessionListParams {
            include_exited: false,
        })
        .await
    {
        Ok(res) => res,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let items = build_attention_queue(&list.sessions, team.as_deref(), now_epoch_ms());
    if as_json {
        let json_items: Vec<Value> = items.iter().map(AttentionItem::to_json).collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&json_items).expect("attention JSON serialization")
        );
    } else {
        print!("{}", format_attention_list(&items));
    }
    ExitCode::SUCCESS
}

pub(crate) async fn handle_reply(
    paths: RuntimePaths,
    target: String,
    text: String,
    no_enter: bool,
    as_json: bool,
) -> ExitCode {
    let mut client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let result = match client
        .quick_reply(SessionQuickReplyParams {
            target,
            text,
            no_enter,
        })
        .await
    {
        Ok(res) => res,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&result).expect("quick_reply JSON serialization")
        );
    } else {
        println!(
            "replied to session {} ({} bytes written, state: {})",
            result.session_id, result.bytes_written, result.status.state
        );
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use wells_protocol::{AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, ProcessState, SessionMeta};

    use super::*;

    #[allow(clippy::too_many_arguments)]
    fn make_session(
        id: &str,
        name: Option<&str>,
        kind: AgentKind,
        team_id: Option<&str>,
        team_name: Option<&str>,
        role: TeamRole,
        running: bool,
        state: AgentState,
        updated_at_ms: u64,
        message: Option<&str>,
        attention: Option<AttentionInfo>,
    ) -> SessionInfo {
        SessionInfo {
            id: SessionId::new(id),
            address: None,
            name: name.map(str::to_owned),
            labels: std::collections::BTreeMap::new(),
            command: vec![kind.as_str().to_owned()],
            cwd: "/tmp/repo".to_owned(),
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            created_at_ms: 1_000,
            process: if running {
                ProcessState::Running { pid: 100 }
            } else {
                ProcessState::Exited {
                    exit_code: Some(0),
                    signal: None,
                    exited_at_ms: 5_000,
                }
            },
            status: AgentStatus {
                state,
                app: Some(kind.as_str().to_owned()),
                message: message.map(str::to_owned),
                updated_at_ms,
                attention,
            },
            meta: SessionMeta {
                agent_kind: Some(kind),
                team_id: team_id.map(str::to_owned),
                team_name: team_name.map(str::to_owned),
                role,
                ..SessionMeta::default()
            },
        }
    }

    #[test]
    fn build_attention_queue_filters_and_sorts_oldest_waiting_first() {
        let now_ms = 200_000;
        let sessions = vec![
            // Exited blocked session must be excluded.
            make_session(
                "s-exited",
                Some("old-exited"),
                AgentKind::Claude,
                Some("team-a"),
                Some("Alpha"),
                TeamRole::Worker,
                false,
                AgentState::Blocked,
                50_000,
                Some("Should ignore"),
                Some(AttentionInfo {
                    reason: Some("Should ignore".into()),
                    choices: vec!["y".into(), "n".into()],
                    since_ms: 50_000,
                    inferred: false,
                }),
            ),
            // Working session without attention must be excluded.
            make_session(
                "s-working",
                Some("busy"),
                AgentKind::Codex,
                Some("team-a"),
                Some("Alpha"),
                TeamRole::Worker,
                true,
                AgentState::Working,
                190_000,
                Some("Building"),
                None,
            ),
            // Newer blocked session (since 188_000 -> wait 12s).
            make_session(
                "s-newer",
                Some("api-worker"),
                AgentKind::Claude,
                Some("team-a"),
                Some("Alpha"),
                TeamRole::Worker,
                true,
                AgentState::Blocked,
                195_000,
                Some("Approve deploy?"),
                Some(AttentionInfo {
                    reason: Some("Approve deploy?".into()),
                    choices: vec!["y".into(), "n".into()],
                    since_ms: 188_000,
                    inferred: false,
                }),
            ),
            // Oldest blocked session (since 75_000 -> wait 2m 5s), inferred!
            make_session(
                "s-oldest",
                Some("db-migrator"),
                AgentKind::Codex,
                Some("team-b"),
                Some("Beta"),
                TeamRole::Lead,
                true,
                AgentState::Blocked,
                75_000,
                Some("Proceed with migration? [y/N]"),
                Some(AttentionInfo {
                    reason: Some("Proceed with migration? [y/N]".into()),
                    choices: vec!["y".into(), "n".into()],
                    since_ms: 75_000,
                    inferred: true,
                }),
            ),
            // Legacy blocked session without AttentionInfo falls back to updated_at_ms (100_000).
            make_session(
                "s-legacy",
                None,
                AgentKind::Shell,
                None,
                None,
                TeamRole::Solo,
                true,
                AgentState::Blocked,
                100_000,
                Some("Legacy prompt"),
                None,
            ),
        ];

        let all = build_attention_queue(&sessions, None, now_ms);
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].session_id.as_str(), "s-oldest");
        assert_eq!(all[0].wait_ms, 125_000);
        assert_eq!(all[1].session_id.as_str(), "s-legacy");
        assert_eq!(all[1].wait_ms, 100_000);
        assert_eq!(all[2].session_id.as_str(), "s-newer");
        assert_eq!(all[2].wait_ms, 12_000);

        // Filter by team_name (case-insensitive) and team_id.
        let by_name = build_attention_queue(&sessions, Some("alpha"), now_ms);
        assert_eq!(by_name.len(), 1);
        assert_eq!(by_name[0].session_id.as_str(), "s-newer");

        let by_id = build_attention_queue(&sessions, Some("team-b"), now_ms);
        assert_eq!(by_id.len(), 1);
        assert_eq!(by_id[0].session_id.as_str(), "s-oldest");
    }

    #[test]
    fn format_wait_duration_and_human_attention_output() {
        assert_eq!(format_wait_duration(0), "0s");
        assert_eq!(format_wait_duration(12_400), "12s");
        assert_eq!(format_wait_duration(125_000), "2m 5s");
        assert_eq!(format_wait_duration(3_780_000), "1h 3m");

        assert_eq!(
            format_attention_list(&[]),
            "No sessions currently need your attention.\n"
        );

        let items = vec![
            AttentionItem {
                session_id: SessionId::new("a1b2c3d4"),
                name: Some("db-migrator".into()),
                agent_kind: Some(AgentKind::Codex),
                team_id: Some("team-beta".into()),
                team_name: Some("Beta".into()),
                role: TeamRole::Worker,
                wait_ms: 125_000,
                attention: Some(AttentionInfo {
                    reason: Some("Proceed with migration? [y/N]".into()),
                    choices: vec!["y".into(), "n".into()],
                    since_ms: 1_000,
                    inferred: true,
                }),
                message: Some("Proceed with migration? [y/N]".into()),
            },
            AttentionItem {
                session_id: SessionId::new("deadbeef"),
                name: Some("api-worker".into()),
                agent_kind: Some(AgentKind::Claude),
                team_id: Some("team-alpha".into()),
                team_name: Some("Alpha".into()),
                role: TeamRole::Lead,
                wait_ms: 12_000,
                attention: Some(AttentionInfo {
                    reason: Some("Approve deploy?".into()),
                    choices: vec!["y".into(), "n".into()],
                    since_ms: 114_000,
                    inferred: false,
                }),
                message: Some("Approve deploy?".into()),
            },
        ];

        let rendered = format_attention_list(&items);
        assert!(rendered.contains("NEEDS YOU (2 sessions, oldest first):"));
        assert!(rendered.contains(
            "1. [codex] db-migrator (a1b2c3d4)  team:Beta (worker)  waiting 2m 5s [inferred]"
        ));
        assert!(rendered.contains("reason: Proceed with migration? [y/N]"));
        assert!(rendered.contains("choices: [y, n]"));
        assert!(
            rendered.contains("2. [claude] api-worker (deadbeef)  team:Alpha (lead)  waiting 12s")
        );
        assert!(!rendered.contains("waiting 12s [inferred]"));
    }
}
