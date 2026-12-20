//! A History › All row (F59, ADR-0043) as the [`ClosedSession`] F55's restore path resumes;
//! team membership is not restored.

use std::collections::BTreeMap;

use wells_core::SessionRecord;
use wells_core::provider_history::HistoryRow;
use wells_protocol::TeamRole;

use super::ClosedSession;

impl ClosedSession {
    #[must_use]
    pub fn from_history(row: &HistoryRow, record: Option<&SessionRecord>) -> Self {
        let mut session = Self {
            session_id: format!("history:{}", row.handle()),
            name: None,
            agent_kind: Some(row.agent_kind.clone()),
            command: Vec::new(),
            cwd: row.cwd.clone().unwrap_or_default(),
            worktree_path: None,
            team_id: None,
            team_name: None,
            role: TeamRole::default(),
            parent_session_id: None,
            agent_session_hash: row.original_id.clone(),
            task_summary: None,
            labels: BTreeMap::new(),
        };
        if let Some(record) = record {
            session.session_id = record.id.as_str().to_owned();
            session.name.clone_from(&record.name);
            session.command.clone_from(&record.command);
            session.cwd.clone_from(&record.cwd);
            session.worktree_path.clone_from(&record.meta.worktree_path);
            session.task_summary.clone_from(&record.meta.task_summary);
            session.labels.clone_from(&record.labels);
        }
        session
    }
}
