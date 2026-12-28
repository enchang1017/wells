use std::collections::HashSet;

use wells_protocol::{SessionId, TeamRole};

use super::{RecoveryLineage, rebind_team, rebound_team, recovered_role};
use crate::recovery::RecoveryRecord;
use crate::statefile::test_support::TempDir;
use crate::team::{TeamRecord, TeamStore};

fn sid(id: &str) -> SessionId {
    SessionId::new(id)
}

fn record(
    id: &str,
    parent: Option<&str>,
    from: Option<&str>,
    into: Option<&str>,
) -> RecoveryRecord {
    let mut rec: RecoveryRecord =
        serde_json::from_value(serde_json::json!({ "session_id": id, "cwd": "/tmp" }))
            .expect("recovery record");
    rec.meta.parent_session_id = parent.map(sid);
    rec.recovered_from_session_id = from.map(sid);
    rec.recovered_into_session_id = into.map(sid);
    rec
}

fn team(lead: Option<&str>, members: &[&str]) -> TeamRecord {
    serde_json::from_value(serde_json::json!({
        "team_id": "alpha-000001",
        "name": "alpha",
        "lead_session_id": lead,
        "member_session_ids": members,
        "cwd": "/tmp",
        "created_at_ms": 1,
    }))
    .expect("team record")
}

fn ids(records: &[RecoveryRecord]) -> Vec<&str> {
    records.iter().map(|rec| rec.session_id.as_str()).collect()
}

#[test]
fn identity_follows_every_earlier_recovery_and_nothing_else() {
    let lineage = RecoveryLineage::from_records(&[
        record("a", None, None, Some("b")),
        record("b", None, Some("a"), None),
        record("other", None, None, None),
    ]);
    assert_eq!(lineage.identity(&sid("b")), vec![sid("b"), sid("a")]);
    assert_eq!(lineage.identity(&sid("a")), vec![sid("a")]);
    assert_eq!(lineage.identity(&sid("other")), vec![sid("other")]);
}

#[test]
fn cyclic_records_terminate() {
    let lineage = RecoveryLineage::from_records(&[
        record("a", Some("b"), Some("b"), Some("b")),
        record("b", Some("a"), Some("a"), Some("a")),
    ]);
    assert_eq!(lineage.identity(&sid("a")).len(), 2);
    let ordered = lineage.parents_first(vec![
        record("a", Some("b"), None, None),
        record("b", Some("a"), None, None),
    ]);
    assert_eq!(ordered.len(), 2);
}

#[test]
fn live_parent_moves_only_to_a_running_successor() {
    let mut lineage = RecoveryLineage::from_records(&[record("a", None, None, Some("b"))]);
    lineage.record(&sid("b"), &sid("c"));
    let running = HashSet::from([sid("c")]);
    assert_eq!(
        lineage.live_parent(Some(&sid("a")), &running),
        Some(sid("c"))
    );
    assert_eq!(
        lineage.live_parent(Some(&sid("a")), &HashSet::new()),
        Some(sid("a"))
    );
    assert_eq!(
        lineage.live_parent(Some(&sid("stranger")), &running),
        Some(sid("stranger"))
    );
    assert_eq!(lineage.live_parent(None, &running), None);
}

#[test]
fn parents_are_recovered_before_children_even_through_a_stale_parent_id() {
    let records = vec![
        record("grandchild", Some("child"), None, None),
        record("child", Some("old-lead"), None, None),
        record("solo", None, None, None),
        record("lead", None, Some("old-lead"), None),
    ];
    let lineage = RecoveryLineage::from_records(&records);
    assert_eq!(
        ids(&lineage.parents_first(records)),
        ["solo", "lead", "child", "grandchild"]
    );
}

#[test]
fn role_follows_the_team_record() {
    let led = team(Some("old"), &["old", "w"]);
    let identity = [sid("new-source"), sid("old")];
    let stranger = [sid("former")];
    for (team, identity, recorded, expected) in [
        (Some(&led), &identity[..], TeamRole::Lead, TeamRole::Lead),
        (Some(&led), &identity[..], TeamRole::Worker, TeamRole::Lead),
        (Some(&led), &stranger[..], TeamRole::Lead, TeamRole::Worker),
        (
            Some(&led),
            &stranger[..],
            TeamRole::Worker,
            TeamRole::Worker,
        ),
        (None, &stranger[..], TeamRole::Lead, TeamRole::Lead),
        (None, &stranger[..], TeamRole::Solo, TeamRole::Solo),
    ] {
        assert_eq!(recovered_role(team, identity, recorded), expected);
    }
}

#[test]
fn rebinding_replaces_the_whole_lineage_and_keeps_order() {
    let stale = team(Some("first"), &["first", "w", "second"]);
    let rebound = rebound_team(&stale, &[sid("second"), sid("first")], &sid("third"));
    assert_eq!(rebound.lead_session_id, Some(sid("third")));
    assert_eq!(rebound.member_session_ids, vec![sid("third"), sid("w")]);
}

#[test]
fn rebinding_a_worker_or_former_lead_keeps_the_current_lead() {
    let current = team(Some("lead"), &["lead", "w"]);
    let worker = rebound_team(&current, &[sid("w")], &sid("w2"));
    assert_eq!(worker.lead_session_id, Some(sid("lead")));
    assert_eq!(worker.member_session_ids, vec![sid("lead"), sid("w2")]);
    let leaderless = rebound_team(&team(None, &["w"]), &[sid("w")], &sid("w2"));
    assert_eq!(leaderless.lead_session_id, None);
}

#[test]
fn rebinding_touches_only_the_named_team() {
    let dir = TempDir::new("lineage-rebind");
    let store = TeamStore::open_at(dir.path()).expect("store");
    let alpha = store
        .create_team("alpha", "/tmp", Some(sid("lead")), None)
        .expect("alpha");
    let beta = store
        .create_team("beta", "/tmp", Some(sid("lead")), None)
        .expect("beta");
    rebind_team(&store, &alpha.team_id, &[sid("lead")], &sid("new")).expect("rebind");
    rebind_team(&store, "missing-000000", &[sid("lead")], &sid("new")).expect("missing team");
    let lead = |id: &str| store.load(id).expect("load").expect("team").lead_session_id;
    assert_eq!(lead(&alpha.team_id), Some(sid("new")));
    assert_eq!(lead(&beta.team_id), Some(sid("lead")));
}
