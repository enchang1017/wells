use std::collections::{BTreeMap, HashMap};

use wells_core::activity::{ActivityState, NativeActivity};
use wells_protocol::{AgentKind, ProcessState, SessionInfo, TeamRole};

use super::session_state_badge;
use crate::state::{AgentVisual, AppState};

#[path = "team_ended.rs"]
mod ended;
pub(super) use ended::with_ended_members;

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
pub(super) enum Surface {
    #[default]
    Terminal,
    Dashboard(String),
    Workflow(String),
    Git(String),
    Activity {
        owner: String,
        item: ActivityKey,
    },
}

impl Surface {
    pub(super) fn is_terminal(&self) -> bool {
        matches!(self, Self::Terminal)
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(super) enum Destination {
    Terminal(String),
    Surface(Surface),
}

pub(super) struct Team<'a> {
    pub(super) id: Option<&'a str>,
    pub(super) name: &'a str,
    pub(super) cwd: Option<&'a str>,
    pub(super) members: Vec<Member<'a>>,
    pub(super) running: usize,
    pub(super) needs_attention: usize,
}

#[derive(Clone)]
pub(super) struct Member<'a> {
    pub(super) destination: Destination,
    pub(super) parent: Option<Destination>,
    pub(super) title: String,
    pub(super) cwd: Option<&'a str>,
    pub(super) role: &'a str,
    pub(super) is_lead: bool,
    pub(super) agent: AgentVisual,
    pub(super) state: &'static str,
    pub(super) color: u32,
    pub(super) task: Option<&'a str>,
    pub(super) model: Option<&'a str>,
    pub(super) started_ms: Option<u64>,
    pub(super) updated_ms: Option<u64>,
    elapsed_end: ElapsedEnd,
    pub(super) ended: bool,
}

#[derive(Clone)]
enum ElapsedEnd {
    Live,
    Observed(u64),
    Unavailable,
}

impl Member<'_> {
    pub(super) fn is_native(&self) -> bool {
        matches!(self.destination, Destination::Surface(_))
    }

    pub(super) fn elapsed_ms(&self, live_now: Option<u64>) -> Option<u64> {
        let start = self.started_ms.filter(|time| *time > 0)?;
        let end = match self.elapsed_end {
            ElapsedEnd::Live => live_now?,
            ElapsedEnd::Observed(end) => end,
            ElapsedEnd::Unavailable => return None,
        };
        end.checked_sub(start)
    }
}

pub(super) fn teams<'a>(
    state: &'a AppState,
    activity: &'a HashMap<String, Vec<NativeActivity>>,
) -> Vec<Team<'a>> {
    let mut groups = BTreeMap::<Option<&str>, Vec<&SessionInfo>>::new();
    for session in &state.sessions {
        groups.entry(session.meta.team_id.as_deref()).or_default();
        if session.meta.team_id.is_none() {
            groups.entry(None).or_default().push(session);
        }
    }

    for record in &state.history.teams {
        if record.archived_at_ms.is_none() {
            groups.entry(Some(record.team_id.as_str())).or_default();
        }
    }

    let mut result = Vec::with_capacity(groups.len());
    for (id, standalone) in groups {
        let record = id.and_then(|id| state.history.teams.iter().find(|team| team.team_id == id));
        if record.is_some_and(|record| record.archived_at_ms.is_some()) {
            continue;
        }
        let sessions = match id {
            Some(id) => state.team_member_sessions(id),
            None => standalone,
        };
        let name = record
            .map(|record| record.name.as_str())
            .or_else(|| sessions.iter().find_map(|s| s.meta.team_name.as_deref()))
            .or(id)
            .unwrap_or("Standalone");
        let cwd = id.and_then(|_| {
            record
                .map(|record| record.cwd.as_str())
                .or_else(|| sessions.first().map(|s| s.cwd.as_str()))
        });
        let running = sessions.iter().filter(|s| !s.process.is_exited()).count();
        let needs_attention = sessions
            .iter()
            .filter(|s| {
                !s.process.is_exited()
                    && (s.status.state == wells_protocol::AgentState::Blocked
                        || s.status.state == wells_protocol::AgentState::Error)
            })
            .count();
        let lead_id = id.and_then(|_| {
            record
                .and_then(|record| record.lead_session_id.as_ref())
                .or_else(|| {
                    sessions
                        .iter()
                        .find(|session| session.meta.role == TeamRole::Lead)
                        .map(|session| &session.id)
                })
        });
        let mut members = Vec::with_capacity(sessions.len());
        for session in sessions {
            let sid = session.id.as_str();
            let agent = state.agent_visual_for(session);
            let (status, color) = session_state_badge(session);
            let is_lead = lead_id == Some(&session.id);
            let role = match session.meta.role {
                _ if is_lead => "Lead",
                TeamRole::Lead | TeamRole::Worker if id.is_some() => "Teammate",
                _ if agent.kind == AgentKind::Shell => "Shell",
                _ if id.is_some() => "Member",
                _ => "Standalone",
            };
            let destination = Destination::Terminal(sid.to_owned());
            members.push(Member {
                destination: destination.clone(),
                parent: session
                    .meta
                    .parent_session_id
                    .as_ref()
                    .map(|parent| Destination::Terminal(parent.as_str().to_owned())),
                title: human_session_title(
                    session.name.as_deref(),
                    &agent.display_name,
                    &session.cwd,
                    members.len() + 1,
                ),
                cwd: Some(session.cwd.as_str()),
                role,
                is_lead,
                agent: agent.clone(),
                state: status,
                color,
                task: session.meta.task_summary.as_deref(),
                model: None,
                started_ms: Some(session.created_at_ms).filter(|time| *time > 0),
                updated_ms: Some(session.status.updated_at_ms).filter(|time| *time > 0),
                elapsed_end: match session.process {
                    ProcessState::Starting | ProcessState::Running { .. } => ElapsedEnd::Live,
                    ProcessState::Exited { exited_at_ms, .. } => ElapsedEnd::Observed(exited_at_ms),
                },
                ended: false,
            });
            if !session.process.is_exited()
                && let Some(entries) = activity.get(sid)
            {
                for item in entries {
                    let color = match item.state {
                        ActivityState::Running => super::COLOR_ACCENT_SKY,
                        ActivityState::Completed => super::COLOR_ACCENT_EMERALD,
                        ActivityState::Created | ActivityState::Idle => super::COLOR_TEXT_SECONDARY,
                    };
                    members.push(Member {
                        destination: Destination::Surface(Surface::Activity {
                            owner: sid.to_owned(),
                            item: activity_key(item),
                        }),
                        parent: Some(destination.clone()),
                        title: item.id.clone(),
                        cwd: None,
                        role: item.role.as_deref().unwrap_or_else(|| item.kind.label()),
                        is_lead: false,
                        agent: agent.clone(),
                        state: item.state.label(),
                        color,
                        task: None,
                        model: item.model.as_deref(),
                        started_ms: item.started_at_ms,
                        updated_ms: Some(item.updated_at_ms),
                        elapsed_end: match item.state {
                            ActivityState::Running => ElapsedEnd::Live,
                            ActivityState::Completed => ElapsedEnd::Observed(item.updated_at_ms),
                            ActivityState::Created | ActivityState::Idle => ElapsedEnd::Unavailable,
                        },
                        ended: false,
                    });
                }
            }
        }

        result.push(Team {
            id,
            name,
            cwd,
            members,
            running,
            needs_attention,
        });
    }
    result.sort_by(|a, b| {
        b.id.is_some()
            .cmp(&a.id.is_some())
            .then_with(|| b.needs_attention.cmp(&a.needs_attention))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.id.cmp(&b.id))
    });
    result
}

pub(super) fn human_session_title(
    name: Option<&str>,
    agent_name: &str,
    cwd: &str,
    ordinal: usize,
) -> String {
    if let Some(name) = name.filter(|name| !name.trim().is_empty()) {
        return name.to_owned();
    }
    let folder = std::path::Path::new(cwd)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("workspace");
    format!("{agent_name} · {folder} · {ordinal}")
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(super) struct ActivityKey {
    kind: &'static str,
    provider_session_id: Option<String>,
    id: String,
}

fn activity_key(item: &NativeActivity) -> ActivityKey {
    ActivityKey {
        kind: item.kind.label(),
        provider_session_id: item.provider_session_id.clone(),
        id: item.id.clone(),
    }
}

/// Each member occurs once even if imported metadata contains a cycle or an
/// explicit parent belongs to a different team.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Branch {
    pub(super) member: usize,
    pub(super) parent: Option<usize>,
    pub(super) depth: usize,
}

pub(super) fn branches(members: &[Member<'_>]) -> Vec<Branch> {
    branches_matching(members, |_| true)
}

pub(super) fn branches_matching(
    members: &[Member<'_>],
    include: impl Fn(&Member<'_>) -> bool,
) -> Vec<Branch> {
    let included: Vec<bool> = members.iter().map(include).collect();
    let keys: HashMap<_, _> = members
        .iter()
        .enumerate()
        .filter(|(index, _)| included[*index])
        .map(|(index, member)| (&member.destination, index))
        .collect();
    let mut children = vec![Vec::new(); members.len()];
    let mut roots = Vec::new();
    for (index, member) in members.iter().enumerate() {
        if !included[index] {
            continue;
        }
        let parent = member.parent.as_ref().and_then(|parent| keys.get(parent));
        match parent {
            Some(&parent) if parent != index => children[parent].push(index),
            _ => roots.push(index),
        }
    }
    roots.sort_by_key(|index| !members[*index].is_lead);
    let mut seen = vec![false; members.len()];
    let mut ordered = Vec::with_capacity(keys.len());
    for root in roots
        .into_iter()
        .chain(0..members.len())
        .filter(|i| included[*i])
    {
        if seen[root] {
            continue;
        }
        let mut pending = vec![Branch {
            member: root,
            parent: None,
            depth: 0,
        }];
        while let Some(node) = pending.pop() {
            if std::mem::replace(&mut seen[node.member], true) {
                continue;
            }
            pending.extend(children[node.member].iter().rev().map(|&member| Branch {
                member,
                parent: Some(node.member),
                depth: node.depth + 1,
            }));
            ordered.push(node);
        }
    }
    ordered
}

pub(super) struct Hit {
    pub(super) title: String,
    pub(super) detail: String,
    pub(super) badge: &'static str,
    pub(super) destination: Destination,
}

fn relevance(terms: &[String], title: &str, detail: &str) -> Option<u32> {
    let title = title.to_lowercase();
    let detail = detail.to_lowercase();
    terms.iter().try_fold(0, |score, term| {
        if title.starts_with(term) {
            Some(score + 3)
        } else if title.contains(term) {
            Some(score + 2)
        } else if detail.contains(term) {
            Some(score + 1)
        } else {
            None
        }
    })
}

pub(super) fn search(teams: &[Team<'_>], query: &str) -> Vec<Hit> {
    let terms: Vec<_> = query.split_whitespace().map(str::to_lowercase).collect();
    let mut hits = Vec::new();
    for team in teams {
        if let Some(id) = team.id {
            let detail = format!("{} · {} · {id}", team.name, team.cwd.unwrap_or_default());
            for (title, badge, surface) in [
                (team.name, "Team", Surface::Dashboard(id.to_owned())),
                ("Dashboard", "View", Surface::Dashboard(id.to_owned())),
                ("Workflow", "View", Surface::Workflow(id.to_owned())),
                ("Git", "View", Surface::Git(id.to_owned())),
            ] {
                if let Some(score) = relevance(&terms, title, &detail) {
                    hits.push((
                        score,
                        Hit {
                            title: title.to_owned(),
                            detail: detail.clone(),
                            badge,
                            destination: Destination::Surface(surface),
                        },
                    ));
                }
            }
        }
        for member in &team.members {
            let detail = format!(
                "{} · {} · {}",
                team.name, member.role, member.agent.display_name
            );
            let search_detail = format!(
                "{detail} {} {} {} {}",
                member.task.unwrap_or_default(),
                member.model.unwrap_or_default(),
                member.state,
                team.cwd.unwrap_or_default(),
            );
            if let Some(score) = relevance(&terms, &member.title, &search_detail) {
                hits.push((
                    score,
                    Hit {
                        title: member.title.clone(),
                        detail,
                        badge: if member.is_native() {
                            "Activity"
                        } else {
                            "Terminal"
                        },
                        destination: member.destination.clone(),
                    },
                ));
            }
        }
    }
    hits.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    hits.into_iter().map(|(_, hit)| hit).collect()
}

#[cfg(test)]
mod tests {
    use wells_core::activity::ActivityKind;
    use wells_core::team::TeamRecord;
    use wells_protocol::{AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, SessionId, SessionMeta};

    use super::*;

    #[test]
    fn unnamed_sessions_use_human_agent_name_instead_of_session_hash() {
        assert_eq!(
            human_session_title(None, "Claude Code", "/work/release", 1),
            "Claude Code · release · 1"
        );
        assert_eq!(
            human_session_title(Some("  "), "Shell", "/work/release", 2),
            "Shell · release · 2"
        );
        assert_eq!(
            human_session_title(Some("Release review"), "Shell", "/work/release", 3),
            "Release review"
        );
    }

    fn session(id: &str, team: Option<&str>, role: TeamRole, parent: Option<&str>) -> SessionInfo {
        SessionInfo {
            id: SessionId::new(id),
            address: None,
            name: Some(id.to_owned()),
            labels: std::collections::BTreeMap::new(),
            command: vec!["claude".to_owned()],
            cwd: "/shared".to_owned(),
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            created_at_ms: 10,
            process: ProcessState::Running { pid: 1 },
            status: AgentStatus::default(),
            meta: SessionMeta {
                team_id: team.map(str::to_owned),
                team_name: team.map(|id| format!("Team {id}")),
                role,
                parent_session_id: parent.map(SessionId::new),
                ..SessionMeta::default()
            },
        }
    }

    fn team(id: &str, lead: Option<&str>) -> TeamRecord {
        TeamRecord {
            schema_version: 1,
            team_id: id.to_owned(),
            name: format!("Project {id}"),
            lead_session_id: lead.map(SessionId::new),
            member_session_ids: Vec::new(),
            cwd: "/shared".to_owned(),
            created_at_ms: 0,
            archived_at_ms: None,
            notes: None,
        }
    }

    #[test]
    fn search_uses_real_team_ids_and_matches_members_and_views_across_teams() {
        let mut state = AppState {
            sessions: vec![
                session("reviewer", Some("alpha"), TeamRole::Lead, None),
                session(
                    "implementer",
                    Some("beta"),
                    TeamRole::Worker,
                    Some("reviewer"),
                ),
                session("own-cli", None, TeamRole::Solo, None),
            ],
            ..AppState::default()
        };
        state.history.teams = vec![team("empty", None)];
        let activity = HashMap::new();
        let groups = teams(&state, &activity);
        assert_eq!(groups.len(), 4);
        assert_eq!(groups[3].id, None);
        assert_eq!(groups[3].members[0].title, "own-cli");
        assert!(branches(&groups[1].members)[0].parent.is_none());
        assert_eq!(
            search(&groups, "BETA workflow")[0].destination,
            Destination::Surface(Surface::Workflow("beta".into()))
        );
        assert_eq!(
            search(&groups, "implementer teammate")[0].destination,
            Destination::Terminal("implementer".into())
        );
        assert_eq!(search(&groups, "shared workflow").len(), 3);
        assert!(
            search(&groups, "shared")
                .iter()
                .any(|hit| { matches!(&hit.destination, Destination::Terminal(_)) })
        );
        assert!(search(&groups, "missing").is_empty());
    }

    #[test]
    fn space_folder_scopes_teams_and_standalone_sessions() {
        use super::super::space_scope::teams_in_space;

        let at = |mut s: SessionInfo, cwd: &str| {
            s.cwd = cwd.to_owned();
            s
        };
        let mut state = AppState {
            sessions: vec![
                at(
                    session("lead", Some("alpha"), TeamRole::Lead, None),
                    "/w/app",
                ),
                at(
                    session("other", Some("beta"), TeamRole::Lead, None),
                    "/w/lib",
                ),
                at(
                    session("shell-in", None, TeamRole::Solo, None),
                    "/w/app/crates",
                ),
                at(session("shell-out", None, TeamRole::Solo, None), "/w/lib"),
                at(session("pinned", None, TeamRole::Solo, None), "/elsewhere"),
            ],
            ..AppState::default()
        };
        let mut alpha = team("alpha", Some("lead"));
        alpha.cwd = "/w/app".to_owned();
        let mut beta = team("beta", Some("other"));
        beta.cwd = "/w/lib".to_owned();
        state.history.teams = vec![alpha, beta];
        let activity = HashMap::new();
        let mounted: std::collections::HashSet<String> = ["pinned".to_owned()].into();

        let all = teams_in_space(teams(&state, &activity), None, &mounted);
        assert_eq!(all.len(), 3);

        let scoped = teams_in_space(teams(&state, &activity), Some("/w/app/"), &mounted);
        let ids: Vec<_> = scoped.iter().map(|team| team.id).collect();
        assert_eq!(ids, [Some("alpha"), None]);
        let solo: Vec<_> = scoped[1]
            .members
            .iter()
            .map(|member| member.title.as_str())
            .collect();
        assert_eq!(solo, ["shell-in", "pinned"]);
    }

    #[test]
    fn recorded_lead_overrides_stale_role_and_parent_edges_survive_cycles() {
        let mut state = AppState {
            sessions: vec![
                session("previous", Some("alpha"), TeamRole::Lead, Some("child")),
                session("current", Some("alpha"), TeamRole::Worker, None),
                session("child", Some("alpha"), TeamRole::Worker, Some("previous")),
            ],
            ..AppState::default()
        };
        state.history.teams.push(team("alpha", Some("current")));
        let activity = HashMap::new();
        let groups = teams(&state, &activity);
        let members = &groups[0].members;
        assert_eq!(
            members
                .iter()
                .filter(|member| member.is_lead)
                .map(|member| member.title.as_str())
                .collect::<Vec<_>>(),
            vec!["current"]
        );
        let layout = branches(members);
        assert_eq!(layout[0].member, 1);
        assert_eq!(layout[1].member, 0);
        assert_eq!(
            layout[2],
            Branch {
                member: 2,
                parent: Some(0),
                depth: 1
            }
        );
        assert_eq!(layout.len(), members.len());
    }

    #[test]
    fn elapsed_uses_live_clock_or_observed_end_only_when_start_is_known() {
        let owner = session("one", Some("alpha"), TeamRole::Lead, None);
        let mut exited = session("two", Some("alpha"), TeamRole::Worker, Some("one"));
        exited.process = ProcessState::Exited {
            exit_code: Some(0),
            signal: None,
            exited_at_ms: 30,
        };
        let state = AppState {
            sessions: vec![owner, exited],
            ..AppState::default()
        };
        let event = |id: &str, state, started_at_ms| NativeActivity {
            kind: ActivityKind::Subagent,
            id: id.into(),
            provider_session_id: None,
            role: None,
            model: None,
            state,
            started_at_ms,
            updated_at_ms: 35,
        };
        let activity = HashMap::from([(
            "one".to_owned(),
            vec![
                event("running", ActivityState::Running, Some(25)),
                event("completed", ActivityState::Completed, Some(25)),
                event("idle", ActivityState::Idle, Some(25)),
                event("missing", ActivityState::Completed, None),
                event("out-of-order", ActivityState::Completed, Some(40)),
            ],
        )]);
        let groups = teams(&state, &activity);
        let elapsed = |title, now| {
            groups[0]
                .members
                .iter()
                .find(|member| member.title == title)
                .expect("member exists")
                .elapsed_ms(now)
        };

        assert_eq!(elapsed("one", Some(50)), Some(40));
        assert_eq!(elapsed("two", Some(50)), Some(20));
        assert_eq!(elapsed("running", Some(50)), Some(25));
        assert_eq!(elapsed("completed", Some(50)), Some(10));
        assert_eq!(elapsed("idle", Some(50)), None);
        assert_eq!(elapsed("missing", Some(50)), None);
        assert_eq!(elapsed("out-of-order", Some(50)), None);
        assert_eq!(elapsed("running", None), None);
        assert_eq!(elapsed("completed", None), Some(10));
    }

    #[test]
    fn native_identity_is_scoped_to_both_owner_and_provider_session() {
        let state = AppState {
            sessions: vec![
                session("one", Some("alpha"), TeamRole::Lead, None),
                session("two", Some("alpha"), TeamRole::Worker, Some("one")),
            ],
            ..AppState::default()
        };
        let event = |provider: &str| NativeActivity {
            kind: ActivityKind::Task,
            id: "task".into(),
            provider_session_id: Some(provider.into()),
            role: None,
            model: None,
            state: ActivityState::Created,
            started_at_ms: None,
            updated_at_ms: 42,
        };
        let activity = HashMap::from([
            (
                "one".to_owned(),
                vec![event("conversation-one"), event("conversation-two")],
            ),
            ("two".to_owned(), vec![event("conversation-one")]),
            ("not-owned".to_owned(), vec![event("conversation-one")]),
        ]);
        let groups = teams(&state, &activity);
        let matches = search(&groups, "task");
        let unique: std::collections::HashSet<_> =
            matches.iter().map(|hit| &hit.destination).collect();
        assert_eq!(matches.len(), 3);
        assert_eq!(unique.len(), 3);
        for branch in branches(&groups[0].members) {
            if let Destination::Surface(Surface::Activity { owner, .. }) =
                &groups[0].members[branch.member].destination
            {
                let parent = branch.parent.expect("activity has an owning terminal");
                assert_eq!(
                    &groups[0].members[parent].destination,
                    &Destination::Terminal(owner.clone())
                );
            }
        }
    }
}
