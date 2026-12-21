use wells_core::{SessionRecord, TEAM_RECORD_SCHEMA_VERSION, TeamRecord};
use wells_protocol::{
    AgentKind, AgentState, AgentStatus, AttentionInfo, DEFAULT_COLS, DEFAULT_ROWS, ProcessState,
    SessionId, SessionInfo, SessionMeta, TeamRole,
};

use super::WellsAppView;

pub(crate) const CHILL: &str = "team-chill";
pub(crate) const PAYMENTS: &str = "team-payments";
pub(crate) const DOCS: &str = "team-docs";
pub(crate) const CHILL_LEAD: &str = "s-chill-lead";
pub(crate) const BLOCKED: &str = "s-chill-migrator";
pub(crate) const DONE: &str = "s-pay-lead";
pub(crate) const SOLO: &str = "s-solo-shell";

struct Spec {
    id: &'static str,
    name: &'static str,
    agent: AgentKind,
    team: Option<(&'static str, &'static str, TeamRole)>,
    state: AgentState,
    cwd: &'static str,
    at: u64,
}

const SPECS: [Spec; 8] = [
    Spec {
        id: CHILL_LEAD,
        name: "Chill lead",
        agent: AgentKind::Claude,
        team: Some((CHILL, "Chill", TeamRole::Lead)),
        state: AgentState::Working,
        cwd: "/tmp/w-radar/Titan/Aqive/CHiLL",
        at: 1_000,
    },
    Spec {
        id: BLOCKED,
        name: "Schema migrator",
        agent: AgentKind::Codex,
        team: Some((CHILL, "Chill", TeamRole::Worker)),
        state: AgentState::Blocked,
        cwd: "/tmp/w-radar/Titan/Aqive/CHiLL",
        at: 1_100,
    },
    Spec {
        id: "s-chill-tests",
        name: "Test writer",
        agent: AgentKind::Gemini,
        team: Some((CHILL, "Chill", TeamRole::Worker)),
        state: AgentState::Working,
        cwd: "/tmp/w-radar/Titan/Aqive/CHiLL",
        at: 1_200,
    },
    Spec {
        id: DONE,
        name: "Payments lead",
        agent: AgentKind::Claude,
        team: Some((PAYMENTS, "Payments", TeamRole::Lead)),
        state: AgentState::Working,
        cwd: "/tmp/w-radar/payments-service",
        at: 1_300,
    },
    Spec {
        id: "s-pay-api",
        name: "API refactor",
        agent: AgentKind::Codex,
        team: Some((PAYMENTS, "Payments", TeamRole::Worker)),
        state: AgentState::Working,
        cwd: "/tmp/w-radar/payments-service",
        at: 1_400,
    },
    Spec {
        id: "s-docs-lead",
        name: "Docs lead",
        agent: AgentKind::Claude,
        team: Some((DOCS, "Docs", TeamRole::Lead)),
        state: AgentState::Idle,
        cwd: "/tmp/w-radar/docs-site",
        at: 1_500,
    },
    Spec {
        id: "s-docs-review",
        name: "Copy editor",
        agent: AgentKind::Cursor,
        team: Some((DOCS, "Docs", TeamRole::Worker)),
        state: AgentState::Working,
        cwd: "/tmp/w-radar/docs-site",
        at: 1_600,
    },
    Spec {
        id: SOLO,
        name: "Scratch shell",
        agent: AgentKind::Shell,
        team: None,
        state: AgentState::Idle,
        cwd: "/tmp/w-radar/scratch",
        at: 1_700,
    },
];

fn session(spec: &Spec, base: u64) -> SessionInfo {
    let at = base + spec.at;
    let (team_id, team_name, role) = match spec.team {
        Some((id, name, role)) => (Some(id.to_owned()), Some(name.to_owned()), role),
        None => (None, None, TeamRole::Solo),
    };
    let attention = (spec.state == AgentState::Blocked).then(|| AttentionInfo {
        reason: Some("Approve the database migration?".to_owned()),
        choices: vec!["Approve".to_owned(), "Reject".to_owned()],
        since_ms: at + 50,
        inferred: false,
    });
    SessionInfo {
        id: SessionId::new(spec.id),
        address: None,
        name: Some(spec.name.to_owned()),
        labels: std::collections::BTreeMap::new(),
        command: vec!["/bin/sh".to_owned()],
        cwd: spec.cwd.to_owned(),
        cols: DEFAULT_COLS,
        rows: DEFAULT_ROWS,
        created_at_ms: at,
        process: ProcessState::Running { pid: 1000 },
        status: AgentStatus {
            state: spec.state,
            app: Some(spec.agent.as_str().to_owned()),
            message: attention.as_ref().and_then(|a| a.reason.clone()),
            updated_at_ms: at + 500,
            attention,
        },
        meta: SessionMeta {
            agent_kind: Some(spec.agent.clone()),
            team_id,
            team_name,
            role,
            parent_session_id: None,
            agent_session_hash: None,
            task_summary: Some(format!("Task for {}", spec.name)),
            worktree_path: None,
            foreground_agent: None,
        },
    }
}

fn team_record(id: &str, name: &str, lead: &str, cwd: &str) -> TeamRecord {
    TeamRecord {
        schema_version: TEAM_RECORD_SCHEMA_VERSION,
        team_id: id.to_owned(),
        name: name.to_owned(),
        lead_session_id: Some(SessionId::new(lead)),
        member_session_ids: Vec::new(),
        cwd: cwd.to_owned(),
        created_at_ms: 1_000,
        archived_at_ms: None,
        notes: None,
    }
}

pub(crate) fn sessions(base: u64) -> Vec<SessionInfo> {
    SPECS.iter().map(|spec| session(spec, base)).collect()
}

impl WellsAppView {
    pub(crate) fn seed_radar_fixture(&mut self, base: u64) {
        let sessions = sessions(base);
        let records: Vec<SessionRecord> = sessions
            .iter()
            .map(|s| SessionRecord::from_spawn(s, s.created_at_ms))
            .collect();
        let teams = vec![
            team_record(CHILL, "Chill", CHILL_LEAD, SPECS[0].cwd),
            team_record(PAYMENTS, "Payments", DONE, SPECS[3].cwd),
            team_record(DOCS, "Docs", "s-docs-lead", SPECS[5].cwd),
        ];
        self.state.daemon_connected = true;
        self.state.apply_sessions(sessions);
        self.state.history.apply_loaded(records, teams);
        let pane = self.state.layout.focused_pane_id();
        self.state
            .layout
            .assign_session_to_pane(pane, Some(CHILL_LEAD.to_owned()));
        self.state.live_panes.insert(pane, CHILL_LEAD.to_owned());
        let rt = self.pane_runtime_mut(pane);
        rt.grid.reset();
        rt.grid
            .feed(b"Chill lead working on the sync engine\r\n> planning next step\r\n");
        self.finish_radar_session(DONE, AgentState::Idle, base + 2_400);
    }

    pub(crate) fn finish_radar_session(&mut self, id: &str, state: AgentState, at: u64) {
        let focused = self.state.layout.active_session_id().map(str::to_owned);
        let Some(session) = self.state.sessions.iter_mut().find(|s| s.id.as_str() == id) else {
            return;
        };
        let previous = session.status.state;
        session.status.state = state;
        session.status.updated_at_ms = at;
        let session = session.clone();
        self.state
            .attention
            .on_status_changed(&session, previous, focused.as_deref());
    }
}
