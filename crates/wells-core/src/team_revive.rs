//! Team revive planning shared by the CLI and the app: decides which members come back,
//! which stay down (manually stopped, missing folder), and summarizes the outcome.

use std::collections::{HashMap, HashSet};

use wells_protocol::{SessionId, SessionInfo, TeamRole};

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
    /// No persisted session record.
    NoRecord,
}

impl SkipReason {
    fn phrase(self) -> &'static str {
        match self {
            Self::AlreadyRunning => "already running",
            Self::ManuallyStopped => "skipped (manually stopped)",
            Self::FolderMissing => "skipped (folder missing)",
            Self::NoRecord => "skipped (no record)",
        }
    }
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

/// Builds the revive plan; `dir_exists` checks whether a working folder still exists.
pub fn plan_team_revive(
    inputs: &ReviveInputs<'_>,
    dir_exists: impl Fn(&str) -> bool,
) -> TeamRevivePlan {
    let records: HashMap<&SessionId, &SessionRecord> =
        inputs.records.iter().map(|r| (&r.id, r)).collect();
    let recovery: HashMap<&SessionId, &RecoveryRecord> =
        inputs.recovery.iter().map(|r| (&r.session_id, r)).collect();
    let live: HashMap<&SessionId, &SessionInfo> = inputs.live.iter().map(|s| (&s.id, s)).collect();
    let mut plan = TeamRevivePlan::default();
    for (old_id, is_lead) in ordered_members(inputs.team) {
        let entry = live.get(&old_id).copied();
        let Some(record) = records.get(&old_id).copied() else {
            let reason = if entry.is_some_and(|s| !s.process.is_exited()) {
                SkipReason::AlreadyRunning
            } else {
                SkipReason::NoRecord
            };
            plan.skipped.push((old_id, reason));
            continue;
        };
        let reason = match classify_member_end(record, recovery.get(&old_id).copied(), entry) {
            MemberEnd::Running => Some(SkipReason::AlreadyRunning),
            MemberEnd::ManualStop => Some(SkipReason::ManuallyStopped),
            _ if !dir_exists(&record.cwd) => Some(SkipReason::FolderMissing),
            _ => None,
        };
        match reason {
            Some(reason) => plan.skipped.push((old_id, reason)),
            None => plan.revive.push(ReviveCandidate {
                remove_exited_entry: entry.is_some(),
                old_id,
                is_lead,
                record: record.clone(),
                name: None,
            }),
        }
    }
    assign_names(&mut plan.revive, inputs.live);
    plan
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
        Self {
            skipped,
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
        format!("Revived team {team_name}: {}", parts.join(", "))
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
