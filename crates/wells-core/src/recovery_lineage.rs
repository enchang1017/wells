use std::collections::{HashMap, HashSet};

use wells_protocol::{SessionId, TeamRole};

use crate::error::CoreError;
use crate::recovery::RecoveryRecord;
use crate::team::{TeamRecord, TeamStore};

#[derive(Debug, Clone, Default)]
pub(crate) struct RecoveryLineage {
    successor: HashMap<SessionId, SessionId>,
    source: HashMap<SessionId, SessionId>,
}

impl RecoveryLineage {
    pub(crate) fn from_records(records: &[RecoveryRecord]) -> Self {
        let source: HashMap<SessionId, SessionId> = records
            .iter()
            .filter_map(|rec| {
                let from = rec.recovered_from_session_id.clone()?;
                Some((rec.session_id.clone(), from))
            })
            .collect();
        let successor = records
            .iter()
            .filter_map(|rec| {
                let from = rec.recovered_from_session_id.clone()?;
                Some((from, rec.session_id.clone()))
            })
            .chain(records.iter().filter_map(|rec| {
                let into = rec.recovered_into_session_id.clone()?;
                Some((rec.session_id.clone(), into))
            }))
            .collect();
        Self { successor, source }
    }

    pub(crate) fn record(&mut self, old: &SessionId, new: &SessionId) {
        self.successor.insert(old.clone(), new.clone());
        self.source.insert(new.clone(), old.clone());
    }

    pub(crate) fn identity(&self, id: &SessionId) -> Vec<SessionId> {
        chain(&self.source, id)
    }

    fn latest(&self, id: &SessionId) -> SessionId {
        chain(&self.successor, id)
            .pop()
            .unwrap_or_else(|| id.clone())
    }

    pub(crate) fn live_parent(
        &self,
        recorded: Option<&SessionId>,
        active: &HashSet<SessionId>,
    ) -> Option<SessionId> {
        let recorded = recorded?;
        let latest = self.latest(recorded);
        Some(if active.contains(&latest) {
            latest
        } else {
            recorded.clone()
        })
    }

    pub(crate) fn parents_first(&self, records: Vec<RecoveryRecord>) -> Vec<RecoveryRecord> {
        let parents: HashMap<SessionId, SessionId> = records
            .iter()
            .filter_map(|rec| {
                let parent = self.latest(rec.meta.parent_session_id.as_ref()?);
                Some((rec.session_id.clone(), parent))
            })
            .collect();
        let mut ordered = records;
        ordered.sort_by_cached_key(|rec| chain(&parents, &rec.session_id).len());
        ordered
    }
}

fn chain(links: &HashMap<SessionId, SessionId>, start: &SessionId) -> Vec<SessionId> {
    let mut seen = HashSet::new();
    std::iter::successors(Some(start), |id| links.get(*id))
        .take_while(|id| seen.insert((*id).clone()))
        .cloned()
        .collect()
}

pub(crate) fn recovered_role(
    team: Option<&TeamRecord>,
    identity: &[SessionId],
    recorded: TeamRole,
) -> TeamRole {
    match team.and_then(|team| team.lead_session_id.as_ref()) {
        Some(lead) if identity.contains(lead) => TeamRole::Lead,
        Some(_) if recorded == TeamRole::Lead => TeamRole::Worker,
        _ => recorded,
    }
}

fn rebound_team(team: &TeamRecord, identity: &[SessionId], new_id: &SessionId) -> TeamRecord {
    let swap = |id: &SessionId| {
        if identity.contains(id) {
            new_id.clone()
        } else {
            id.clone()
        }
    };
    let mut seen = HashSet::new();
    TeamRecord {
        lead_session_id: team.lead_session_id.as_ref().map(swap),
        member_session_ids: team
            .member_session_ids
            .iter()
            .map(swap)
            .chain([new_id.clone()])
            .filter(|id| seen.insert(id.clone()))
            .collect(),
        archived_at_ms: None,
        ..team.clone()
    }
}

pub(crate) fn load_team(
    store: Option<&TeamStore>,
    team_id: Option<&str>,
    warnings: &mut Vec<String>,
) -> Option<TeamRecord> {
    let team_id = team_id?;
    store?.load(team_id).unwrap_or_else(|err| {
        warnings.push(format!("failed to load team {team_id}: {err}"));
        None
    })
}

pub(crate) fn rebind_team(
    store: &TeamStore,
    team_id: &str,
    identity: &[SessionId],
    new_id: &SessionId,
) -> Result<(), CoreError> {
    match store.load(team_id)? {
        Some(team) => store.save(&rebound_team(&team, identity, new_id)),
        None => Ok(()),
    }
}

#[cfg(test)]
#[path = "recovery_lineage_tests.rs"]
mod tests;
