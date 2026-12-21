use wells_protocol::{AgentKind, AgentState, ProcessState, SessionInfo};

use super::team_model::{Destination, Team};
use crate::attention::{AttentionTracker, UnreadReason};
use crate::state::AppState;

pub(super) const NEEDS_YOU_LIMIT: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum RadarState {
    NeedsYou,
    Error,
    Done,
    Working,
    Idle,
    Exited,
}

impl RadarState {
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs you",
            Self::Error => "Error",
            Self::Done => "Done",
            Self::Working => "Working",
            Self::Idle => "Idle",
            Self::Exited => "Exited",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RadarAgent {
    pub(super) session_id: String,
    pub(super) name: String,
    pub(super) kind: AgentKind,
    pub(super) state: RadarState,
    pub(super) attention: bool,
    pub(super) live: bool,
    pub(super) since_ms: u64,
    pub(super) reason: Option<String>,
    pub(super) team: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RadarTeam {
    pub(super) id: Option<String>,
    pub(super) name: String,
    pub(super) agents: Vec<RadarAgent>,
}

impl RadarTeam {
    pub(super) fn count(&self, state: RadarState) -> usize {
        self.agents.iter().filter(|a| a.state == state).count()
    }

    pub(super) fn live(&self) -> usize {
        self.agents.iter().filter(|a| a.live).count()
    }

    pub(super) fn attention(&self) -> usize {
        self.agents.iter().filter(|a| a.attention).count()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct RadarSummary {
    pub(super) teams: usize,
    pub(super) running: usize,
    pub(super) needs_you: usize,
    pub(super) done: usize,
    pub(super) errors: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct RadarSnapshot {
    pub(super) teams: Vec<RadarTeam>,
    pub(super) summary: RadarSummary,
    pub(super) needs_you: Vec<RadarAgent>,
}

pub(super) fn classify(
    exited: bool,
    state: AgentState,
    unread: Option<UnreadReason>,
) -> (RadarState, bool) {
    if unread == Some(UnreadReason::BackgroundDone) {
        return (RadarState::Done, true);
    }
    if exited {
        return (RadarState::Exited, false);
    }
    match state {
        AgentState::Blocked => (RadarState::NeedsYou, true),
        AgentState::Error => (RadarState::Error, true),
        AgentState::Working => (RadarState::Working, false),
        AgentState::Done => (RadarState::Done, false),
        AgentState::Idle => (RadarState::Idle, false),
    }
}

fn since_ms(session: &SessionInfo) -> u64 {
    if let ProcessState::Exited { exited_at_ms, .. } = session.process {
        return exited_at_ms.max(session.status.updated_at_ms);
    }
    session
        .status
        .attention
        .as_ref()
        .filter(|_| session.status.state == AgentState::Blocked)
        .map_or(session.status.updated_at_ms, |a| a.since_ms)
}

fn reason(session: &SessionInfo, state: RadarState) -> Option<String> {
    let text = match state {
        RadarState::NeedsYou => session
            .status
            .attention
            .as_ref()
            .and_then(|a| a.reason.clone())
            .or_else(|| session.status.message.clone()),
        RadarState::Error => session.status.message.clone(),
        RadarState::Done => Some("Finished, not seen yet".to_owned()),
        _ => None,
    };
    text.filter(|t| !t.trim().is_empty())
}

pub(super) fn radar_agent(
    session: &SessionInfo,
    name: String,
    kind: AgentKind,
    team: &str,
    attention: &AttentionTracker,
) -> RadarAgent {
    let (state, flagged) = classify(
        session.process.is_exited(),
        session.status.state,
        attention.unread_reason(session.id.as_str()),
    );
    RadarAgent {
        session_id: session.id.as_str().to_owned(),
        name,
        kind,
        state,
        attention: flagged,
        live: !session.process.is_exited(),
        since_ms: since_ms(session),
        reason: reason(session, state),
        team: team.to_owned(),
    }
}

fn radar_team(team: &Team<'_>, state: &AppState) -> Option<RadarTeam> {
    let agents: Vec<RadarAgent> = team
        .members
        .iter()
        .filter_map(|member| match &member.destination {
            Destination::Terminal(id) => state.session_by_id(id).map(|session| {
                radar_agent(
                    session,
                    member.title.clone(),
                    member.agent.kind.clone(),
                    team.name,
                    &state.attention,
                )
            }),
            Destination::Surface(_) => None,
        })
        .collect();
    let keep = agents.iter().any(|a| a.attention || a.live);
    keep.then(|| RadarTeam {
        id: team.id.map(str::to_owned),
        name: team.name.to_owned(),
        agents,
    })
}

pub(super) fn snapshot(teams: &[Team<'_>], state: &AppState) -> RadarSnapshot {
    let mut teams: Vec<RadarTeam> = teams.iter().filter_map(|t| radar_team(t, state)).collect();
    teams.sort_by(|a, b| {
        b.id.is_some()
            .cmp(&a.id.is_some())
            .then_with(|| b.attention().cmp(&a.attention()))
    });
    let summary = summarize(&teams);
    let mut needs_you: Vec<RadarAgent> = teams
        .iter()
        .flat_map(|team| team.agents.iter().filter(|a| a.attention).cloned())
        .collect();
    needs_you.sort_by(|a, b| {
        b.since_ms
            .cmp(&a.since_ms)
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    needs_you.truncate(NEEDS_YOU_LIMIT);
    RadarSnapshot {
        teams,
        summary,
        needs_you,
    }
}

pub(super) fn summarize(teams: &[RadarTeam]) -> RadarSummary {
    let agents = || teams.iter().flat_map(|team| team.agents.iter());
    RadarSummary {
        teams: teams.iter().filter(|team| team.id.is_some()).count(),
        running: teams.iter().map(RadarTeam::live).sum(),
        needs_you: agents().filter(|a| a.state == RadarState::NeedsYou).count(),
        done: agents()
            .filter(|a| a.state == RadarState::Done && a.attention)
            .count(),
        errors: agents().filter(|a| a.state == RadarState::Error).count(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(id: &str, state: RadarState, attention: bool, since_ms: u64) -> RadarAgent {
        RadarAgent {
            session_id: id.to_owned(),
            name: id.to_owned(),
            kind: AgentKind::Claude,
            state,
            attention,
            live: state != RadarState::Exited,
            since_ms,
            reason: None,
            team: "t".to_owned(),
        }
    }

    #[test]
    fn classify_maps_every_state_and_unread_reason() {
        let cases = [
            (false, AgentState::Blocked, None, RadarState::NeedsYou, true),
            (false, AgentState::Error, None, RadarState::Error, true),
            (false, AgentState::Working, None, RadarState::Working, false),
            (false, AgentState::Idle, None, RadarState::Idle, false),
            (false, AgentState::Done, None, RadarState::Done, false),
            (true, AgentState::Blocked, None, RadarState::Exited, false),
            (true, AgentState::Working, None, RadarState::Exited, false),
            (
                true,
                AgentState::Done,
                Some(UnreadReason::BackgroundDone),
                RadarState::Done,
                true,
            ),
            (
                false,
                AgentState::Idle,
                Some(UnreadReason::BackgroundDone),
                RadarState::Done,
                true,
            ),
            (
                false,
                AgentState::Blocked,
                Some(UnreadReason::NeedsReply),
                RadarState::NeedsYou,
                true,
            ),
        ];
        for (exited, state, unread, want, flagged) in cases {
            assert_eq!(
                classify(exited, state, unread),
                (want, flagged),
                "{exited} {state:?} {unread:?}"
            );
        }
    }

    #[test]
    fn summary_counts_real_teams_live_agents_and_unseen_done_only() {
        let teams = vec![
            RadarTeam {
                id: Some("a".to_owned()),
                name: "A".to_owned(),
                agents: vec![
                    agent("a1", RadarState::Working, false, 1),
                    agent("a2", RadarState::NeedsYou, true, 2),
                    agent("a3", RadarState::Exited, false, 3),
                ],
            },
            RadarTeam {
                id: None,
                name: "Standalone".to_owned(),
                agents: vec![
                    agent("s1", RadarState::Done, true, 4),
                    agent("s2", RadarState::Done, false, 5),
                    agent("s3", RadarState::Error, true, 6),
                ],
            },
        ];
        assert_eq!(
            summarize(&teams),
            RadarSummary {
                teams: 1,
                running: 5,
                needs_you: 1,
                done: 1,
                errors: 1,
            }
        );
        assert_eq!(teams[0].live(), 2);
        assert_eq!(teams[1].attention(), 2);
        assert_eq!(teams[1].count(RadarState::Done), 2);
    }

    #[test]
    fn labels_are_distinct() {
        let states = [
            RadarState::NeedsYou,
            RadarState::Error,
            RadarState::Done,
            RadarState::Working,
            RadarState::Idle,
            RadarState::Exited,
        ];
        let labels: std::collections::HashSet<&str> = states.iter().map(|s| s.label()).collect();
        assert_eq!(labels.len(), states.len());
    }
}
