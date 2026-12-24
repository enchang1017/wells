//! Team revive planning shared by the CLI and the app: decides which members come back,
//! which stay down (manually stopped, missing folder), and summarizes the outcome.

use std::collections::{HashMap, HashSet};

use wells_protocol::{AgentKind, SessionId, SessionInfo, TeamRole};

use crate::persist::{AuditKind, SessionRecord};
use crate::recovery::RecoveryRecord;
use crate::team::{ReviveTeamOverride, TeamRecord};

/// How a team member's previous run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberEnd {
    /// Still running in the daemon.
    Running,
    /// Killed or removed by the user.
    ManualStop,
    /// Lost to a daemon shutdown, restart, or crash.
    Interrupted,
    /// Exited on its own while the daemon stayed up.
    Exited,
}

/// Why a member is not revived.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SkipReason {
    /// Already running.
    AlreadyRunning,
    /// Killed or removed by the user.
    ManuallyStopped,
    /// Working folder no longer exists.
    FolderMissing,
    /// A plain command (not an agent or interactive shell) that must not re-run on its own.
    NotAgent,
    /// No persisted session record.
    NoRecord,
}

impl SkipReason {
    fn phrase(self) -> &'static str {
        match self {
            Self::AlreadyRunning => "already running",
            Self::ManuallyStopped => "skipped (manually stopped)",
            Self::FolderMissing => "skipped (folder missing)",
            Self::NotAgent => "skipped (command, not an agent)",
            Self::NoRecord => "skipped (no record)",
        }
    }
}

const INTERACTIVE_SHELLS: &[&str] = &[
    "sh", "bash", "zsh", "fish", "dash", "ksh", "tcsh", "csh", "nu",
];
const INTERACTIVE_SHELL_FLAGS: &[&str] = &["-l", "-i", "-il", "-li", "--login", "--interactive"];

/// `true` when `record` is safe to start again unattended: a coding agent (resumable or
/// re-launched) or an interactive shell with no command of its own. Plain commands such as
/// `cargo build` or deploy scripts are never re-run.
pub fn is_revivable_kind(record: &SessionRecord) -> bool {
    let kind = record
        .meta
        .agent_kind
        .clone()
        .unwrap_or_else(|| crate::adapters::detect_from_command(&record.command));
    if kind != AgentKind::Shell {
        return true;
    }
    is_interactive_shell(&record.command)
}

/// `true` for a bare shell invocation such as `/bin/zsh` or `zsh -l`.
pub fn is_interactive_shell(command: &[String]) -> bool {
    let Some((binary, args)) = command.split_first() else {
        return false;
    };
    let name = std::path::Path::new(binary)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .trim_start_matches('-');
    INTERACTIVE_SHELLS.contains(&name)
        && args
            .iter()
            .all(|arg| INTERACTIVE_SHELL_FLAGS.contains(&arg.as_str()))
}

/// Classifies how `record` ended, preferring the recovery sidecar when present.
pub fn classify_member_end(
    record: &SessionRecord,
    recovery: Option<&RecoveryRecord>,
    live: Option<&SessionInfo>,
) -> MemberEnd {
    if live.is_some_and(|session| !session.process.is_exited()) {
        return MemberEnd::Running;
    }
    if recovery.is_some_and(|rec| rec.manual_terminated) || record.removed_at_ms.is_some() {
        return MemberEnd::ManualStop;
    }
    let lost = record
        .events
        .iter()
        .any(|entry| matches!(entry.kind, AuditKind::Lost { .. }));
    if recovery.is_some_and(|rec| rec.interrupted_by_daemon) || lost || !record.is_finished() {
        return MemberEnd::Interrupted;
    }
    MemberEnd::Exited
}

/// One member that will be respawned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviveCandidate {
    /// Session ID being replaced in the team.
    pub old_id: SessionId,
    /// `true` for the team lead.
    pub is_lead: bool,
    /// Persisted record to revive from.
    pub record: SessionRecord,
    /// Name to spawn with (renamed when the original is taken).
    pub name: Option<String>,
    /// `true` when an exited daemon entry with `old_id` must be removed first.
    pub remove_exited_entry: bool,
}

/// Ordered revive plan for one team.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TeamRevivePlan {
    /// Members to respawn, lead first.
    pub revive: Vec<ReviveCandidate>,
    /// Members left down, with the reason.
    pub skipped: Vec<(SessionId, SkipReason)>,
}

/// Everything the planner reads.
pub struct ReviveInputs<'a> {
    /// Team being revived.
    pub team: &'a TeamRecord,
    /// Persisted session records.
    pub records: &'a [SessionRecord],
    /// Persisted recovery sidecars.
    pub recovery: &'a [RecoveryRecord],
    /// Daemon sessions, including exited ones.
    pub live: &'a [SessionInfo],
}

/// Returns `(member_id, is_lead)` with the lead first, then members in team order, deduplicated.
pub fn ordered_members(team: &TeamRecord) -> Vec<(SessionId, bool)> {
    let mut seen = HashSet::new();
    team.lead_session_id
        .iter()
        .map(|id| (id.clone(), true))
        .chain(team.member_session_ids.iter().map(|id| (id.clone(), false)))
        .filter(|(id, _)| seen.insert(id.clone()))
        .collect()
}

/// Window around the team's last recorded exit within which unregistered children count as
/// having gone down with the team.
pub const TEAM_DOWN_WINDOW_MS: u64 = 120_000;

struct Lookup<'a> {
    records: HashMap<&'a SessionId, &'a SessionRecord>,
    recovery: HashMap<&'a SessionId, &'a RecoveryRecord>,
    live: HashMap<&'a SessionId, &'a SessionInfo>,
}

impl<'a> Lookup<'a> {
    fn new(inputs: &ReviveInputs<'a>) -> Self {
        Self {
            records: inputs.records.iter().map(|r| (&r.id, r)).collect(),
            recovery: inputs.recovery.iter().map(|r| (&r.session_id, r)).collect(),
            live: inputs.live.iter().map(|s| (&s.id, s)).collect(),
        }
    }

    fn end(&self, record: &SessionRecord) -> MemberEnd {
        classify_member_end(
            record,
            self.recovery.get(&record.id).copied(),
            self.live.get(&record.id).copied(),
        )
    }
}

/// Builds the revive plan; `dir_exists` checks whether a working folder still exists.
///
/// Registered members come first (lead first). Sessions that were started inside the team but
/// never registered (tagged with the team ID, or children of a team session) follow when they
/// went down together with the team.
pub fn plan_team_revive(
    inputs: &ReviveInputs<'_>,
    dir_exists: impl Fn(&str) -> bool,
) -> TeamRevivePlan {
    let lookup = Lookup::new(inputs);
    let mut plan = TeamRevivePlan::default();
    for (old_id, is_lead) in ordered_members(inputs.team) {
        plan_member(&lookup, &mut plan, old_id, is_lead, &dir_exists);
    }
    for record in went_down_with_team(inputs, &lookup) {
        if !is_revivable_kind(record) {
            plan.skipped.push((record.id.clone(), SkipReason::NotAgent));
        } else if dir_exists(&record.cwd) {
            plan.revive.push(candidate(&lookup, record, false));
        }
    }
    assign_names(&mut plan.revive, inputs.live);
    plan
}

fn candidate(lookup: &Lookup<'_>, record: &SessionRecord, is_lead: bool) -> ReviveCandidate {
    ReviveCandidate {
        remove_exited_entry: lookup.live.contains_key(&record.id),
        old_id: record.id.clone(),
        is_lead,
        record: record.clone(),
        name: None,
    }
}

fn plan_member(
    lookup: &Lookup<'_>,
    plan: &mut TeamRevivePlan,
    old_id: SessionId,
    is_lead: bool,
    dir_exists: &impl Fn(&str) -> bool,
) {
    let entry = lookup.live.get(&old_id).copied();
    let Some(record) = lookup.records.get(&old_id).copied() else {
        let reason = if entry.is_some_and(|s| !s.process.is_exited()) {
            SkipReason::AlreadyRunning
        } else {
            SkipReason::NoRecord
        };
        plan.skipped.push((old_id, reason));
        return;
    };
    let reason = match lookup.end(record) {
        MemberEnd::Running => Some(SkipReason::AlreadyRunning),
        MemberEnd::ManualStop => Some(SkipReason::ManuallyStopped),
        _ if !is_revivable_kind(record) => Some(SkipReason::NotAgent),
        _ if !dir_exists(&record.cwd) => Some(SkipReason::FolderMissing),
        _ => None,
    };
    match reason {
        Some(reason) => plan.skipped.push((old_id, reason)),
        None => plan.revive.push(candidate(lookup, record, is_lead)),
    }
}

/// Unregistered team sessions (tagged with the team, or descendants of a team session) that
/// ended involuntarily within [`TEAM_DOWN_WINDOW_MS`] of the team's last recorded exit.
pub fn unregistered_team_sessions<'a>(inputs: &ReviveInputs<'a>) -> Vec<&'a SessionRecord> {
    let team = inputs.team;
    let mut in_team: HashSet<&SessionId> = team
        .member_session_ids
        .iter()
        .chain(team.lead_session_id.iter())
        .collect();
    let mut found = Vec::new();
    for record in inputs.records {
        let tagged = record.meta.team_id.as_deref() == Some(team.team_id.as_str());
        let untagged_child = record.meta.team_id.is_none()
            && record
                .meta
                .parent_session_id
                .as_ref()
                .is_some_and(|parent| in_team.contains(parent));
        if !in_team.contains(&record.id) && (tagged || untagged_child) {
            in_team.insert(&record.id);
            found.push(record);
        }
    }
    found
}

fn went_down_with_team<'a>(
    inputs: &ReviveInputs<'a>,
    lookup: &Lookup<'_>,
) -> Vec<&'a SessionRecord> {
    let found = unregistered_team_sessions(inputs);
    let team_down_ms = ordered_members(inputs.team)
        .iter()
        .filter_map(|(id, _)| lookup.records.get(id).copied())
        .chain(found.iter().copied())
        .filter_map(exited_at_ms)
        .max();
    let Some(team_down_ms) = team_down_ms else {
        return Vec::new();
    };
    found
        .into_iter()
        .filter(|record| {
            let involuntary = match lookup.end(record) {
                MemberEnd::Interrupted => true,
                MemberEnd::Exited => ended_by_signal(record),
                MemberEnd::Running | MemberEnd::ManualStop => false,
            };
            involuntary
                && exited_at_ms(record).is_none_or(|at| at + TEAM_DOWN_WINDOW_MS >= team_down_ms)
        })
        .collect()
}

fn exited_at_ms(record: &SessionRecord) -> Option<u64> {
    match record.process {
        wells_protocol::ProcessState::Exited { exited_at_ms, .. } => Some(exited_at_ms),
        _ => None,
    }
}

fn ended_by_signal(record: &SessionRecord) -> bool {
    matches!(
        record.process,
        wells_protocol::ProcessState::Exited {
            signal: Some(_),
            ..
        }
    )
}

fn assign_names(candidates: &mut [ReviveCandidate], live: &[SessionInfo]) {
    let replaced: HashSet<&SessionId> = candidates
        .iter()
        .filter(|c| c.remove_exited_entry)
        .map(|c| &c.old_id)
        .collect();
    let mut taken: HashSet<String> = live
        .iter()
        .filter(|s| !replaced.contains(&s.id))
        .filter_map(|s| s.name.clone())
        .collect();
    for candidate in candidates.iter_mut() {
        candidate.name = free_revive_name(candidate.record.name.as_deref(), &taken);
        if let Some(name) = &candidate.name {
            taken.insert(name.clone());
        }
    }
}

/// Returns `name` when free, otherwise `<name>-revived`, `<name>-revived-2`, … (or `None`).
pub fn free_revive_name(name: Option<&str>, taken: &HashSet<String>) -> Option<String> {
    let base = name.map(str::trim).filter(|n| !n.is_empty())?;
    if !taken.contains(base) {
        return Some(base.to_owned());
    }
    (1..=20)
        .map(|n| match n {
            1 => format!("{base}-revived"),
            n => format!("{base}-revived-{n}"),
        })
        .find(|candidate| !taken.contains(candidate))
}

/// Parent for a revived member: remapped original parent, else the (possibly new) lead.
pub fn revive_parent(
    candidate: &ReviveCandidate,
    remap: &HashMap<SessionId, SessionId>,
    lead: Option<&SessionId>,
) -> Option<SessionId> {
    if candidate.is_lead {
        return None;
    }
    candidate
        .record
        .meta
        .parent_session_id
        .as_ref()
        .and_then(|parent| remap.get(parent).cloned())
        .or_else(|| lead.cloned())
}

/// Team override for a revived member.
pub fn revive_override(
    team: &TeamRecord,
    candidate: &ReviveCandidate,
    parent_session_id: Option<SessionId>,
) -> ReviveTeamOverride {
    ReviveTeamOverride {
        team_id: team.team_id.clone(),
        team_name: team.name.clone(),
        role: Some(if candidate.is_lead {
            TeamRole::Lead
        } else {
            TeamRole::Worker
        }),
        parent_session_id,
    }
}

/// Outcome counters for one team revive.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReviveSummary {
    /// Members started.
    pub started: usize,
    /// Skipped members per reason.
    pub skipped: Vec<(SkipReason, usize)>,
    /// Failure messages (`label: error`).
    pub failures: Vec<String>,
    /// Labels of resumable members revived without a saved conversation.
    pub fresh: Vec<String>,
}

impl ReviveSummary {
    /// Starts a summary with the plan's skip counts.
    pub fn from_plan(plan: &TeamRevivePlan) -> Self {
        let mut counts: HashMap<SkipReason, usize> = HashMap::new();
        for (_, reason) in &plan.skipped {
            *counts.entry(*reason).or_default() += 1;
        }
        let mut skipped: Vec<(SkipReason, usize)> = counts.into_iter().collect();
        skipped.sort();
        let registry = crate::adapters::AgentRegistry::builtin();
        let fresh = plan
            .revive
            .iter()
            .filter(|candidate| crate::resume_recovery::starts_fresh(&candidate.record, &registry))
            .map(|candidate| member_label(&candidate.record))
            .collect();
        Self {
            skipped,
            fresh,
            ..Self::default()
        }
    }

    /// Number of members skipped for `reason`.
    pub fn skipped_for(&self, reason: SkipReason) -> usize {
        self.skipped
            .iter()
            .find(|(r, _)| *r == reason)
            .map_or(0, |(_, n)| *n)
    }

    /// Single-line banner text describing the whole revive.
    pub fn banner(&self, team_name: &str) -> String {
        let mut parts = vec![format!("{} started", self.started)];
        parts.extend(
            self.skipped
                .iter()
                .map(|(reason, n)| format!("{n} {}", reason.phrase())),
        );
        if let Some(first) = self.failures.first() {
            parts.push(format!("{} failed ({first})", self.failures.len()));
        }
        let fresh = if self.fresh.is_empty() {
            String::new()
        } else {
            format!(
                "; {}: no saved conversation, started fresh",
                self.fresh.join(", ")
            )
        };
        format!("Revived team {team_name}: {}{fresh}", parts.join(", "))
    }
}

/// Short label for a member in messages: name, else 8-char ID.
pub fn member_label(record: &SessionRecord) -> String {
    record
        .name
        .clone()
        .unwrap_or_else(|| record.id.as_str().chars().take(8).collect())
}

#[cfg(test)]
#[path = "team_revive_tests.rs"]
mod tests;
