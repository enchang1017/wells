use std::collections::HashSet;

use wells_core::session_title::record_title;
use wells_core::{AuditKind, SessionRecord, TeamRecord};
use wells_protocol::ProcessState;

use super::{Destination, ElapsedEnd, Member, Team};
use crate::state::AppState;

pub(in crate::ui) fn with_ended_members<'a>(team: &Team<'a>, state: &'a AppState) -> Team<'a> {
    let mut members = team.members.clone();
    let record = team
        .id
        .and_then(|id| state.history.teams.iter().find(|t| t.team_id == id));
    if let Some(record) = record {
        members.extend(ended_members(record, &members, state));
    }
    Team {
        id: team.id,
        name: team.name,
        cwd: team.cwd,
        members,
        running: team.running,
        needs_attention: team.needs_attention,
    }
}

fn ended_members<'a>(
    team: &TeamRecord,
    present: &[Member<'a>],
    state: &'a AppState,
) -> Vec<Member<'a>> {
    let shown: HashSet<&str> = present
        .iter()
        .filter_map(|member| match &member.destination {
            Destination::Terminal(id) => Some(id.as_str()),
            Destination::Surface(_) => None,
        })
        .collect();
    team.member_session_ids
        .iter()
        .filter(|id| !shown.contains(id.as_str()))
        .filter_map(|id| state.history.sessions.iter().find(|r| &r.id == id))
        .map(|record| {
            let is_lead = team.lead_session_id.as_ref() == Some(&record.id);
            ended_member(record, is_lead, state)
        })
        .collect()
}

fn ended_state(record: &SessionRecord) -> &'static str {
    let lost = record
        .events
        .iter()
        .any(|entry| matches!(entry.kind, AuditKind::Lost { .. }));
    if lost {
        "Lost"
    } else if record.removed_at_ms.is_some() {
        "Removed"
    } else {
        "Exited"
    }
}

fn ended_member<'a>(record: &'a SessionRecord, is_lead: bool, state: &'a AppState) -> Member<'a> {
    Member {
        destination: Destination::Terminal(record.id.as_str().to_owned()),
        parent: record
            .meta
            .parent_session_id
            .as_ref()
            .map(|parent| Destination::Terminal(parent.as_str().to_owned())),
        title: record_title(record, &state.registry, None),
        cwd: Some(record.cwd.as_str()),
        role: if is_lead { "Lead" } else { "Teammate" },
        is_lead,
        agent: state.agent_visual_for_record(record),
        state: ended_state(record),
        color: crate::ui::COLOR_TEXT_MUTED,
        task: record.meta.task_summary.as_deref(),
        model: None,
        started_ms: Some(record.created_at_ms).filter(|time| *time > 0),
        updated_ms: Some(record.status.updated_at_ms).filter(|time| *time > 0),
        elapsed_end: match record.process {
            ProcessState::Exited { exited_at_ms, .. } => ElapsedEnd::Observed(exited_at_ms),
            _ => ElapsedEnd::Unavailable,
        },
        ended: true,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};

    use wells_core::AgentRegistry;
    use wells_protocol::{AgentStatus, SessionId, SessionInfo, SessionMeta, TeamRole};

    use super::*;
    use crate::layout::WorkspaceLayout;
    use crate::ui::team_model::teams;

    fn session(id: &str, process: ProcessState) -> SessionInfo {
        SessionInfo {
            id: SessionId::new(id),
            address: None,
            name: None,
            labels: BTreeMap::new(),
            command: vec!["claude".into()],
            cwd: "/work/app".into(),
            cols: 80,
            rows: 24,
            created_at_ms: 10,
            process,
            status: AgentStatus::default(),
            meta: SessionMeta {
                team_id: Some("t1".into()),
                role: TeamRole::Worker,
                parent_session_id: Some(SessionId::new("lead")),
                ..SessionMeta::default()
            },
        }
    }

    fn team_record(members: &[&str]) -> TeamRecord {
        TeamRecord {
            schema_version: 1,
            team_id: "t1".into(),
            name: "App".into(),
            lead_session_id: Some(SessionId::new("lead")),
            member_session_ids: members.iter().map(|m| SessionId::new(*m)).collect(),
            cwd: "/work/app".into(),
            created_at_ms: 1,
            archived_at_ms: None,
            notes: None,
        }
    }

    #[test]
    fn dashboard_team_adds_dead_members_from_history_dimmed_with_titles() {
        let mut state =
            AppState::with_registry(WorkspaceLayout::default(), AgentRegistry::builtin());
        state.apply_sessions(vec![session("lead", ProcessState::Running { pid: 1 })]);
        let mut lost =
            SessionRecord::from_spawn(&session("w1", ProcessState::Running { pid: 2 }), 5)
                .mark_lost(9, "daemon restarted");
        lost.auto_title = Some("fix the parser".into());
        let mut removed =
            SessionRecord::from_spawn(&session("w2", ProcessState::Running { pid: 3 }), 6);
        removed.removed_at_ms = Some(8);
        state.history.apply_loaded(
            vec![lost, removed],
            vec![team_record(&["lead", "w1", "w2", "missing"])],
        );

        let activity = HashMap::new();
        let groups = teams(&state, &activity);
        let team = groups.iter().find(|t| t.id == Some("t1")).expect("team");
        assert_eq!(team.members.len(), 1);
        let full = with_ended_members(team, &state);
        let rows: Vec<(&str, &str, bool)> = full
            .members
            .iter()
            .map(|m| (m.title.as_str(), m.state, m.ended))
            .collect();
        assert_eq!(rows[1], ("fix the parser", "Lost", true));
        assert_eq!(rows[2].1, "Removed");
        assert!(rows[2].0.starts_with("Claude Code · app"), "{}", rows[2].0);
        assert_eq!(full.members.len(), 3);
        assert!(!full.members[0].ended);
        assert_eq!(
            full.members[1].parent,
            Some(Destination::Terminal("lead".into()))
        );
    }
}
