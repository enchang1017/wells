use std::collections::{BTreeMap, HashMap, HashSet};

use wells_protocol::{
    AgentKind, AgentState, AgentStatus, ProcessState, SessionId, SessionInfo, SessionMeta,
};

use super::*;
use crate::adapters::AgentRegistry;
use crate::team::build_revive_spawn_params;

fn info(id: &str, name: Option<&str>, process: ProcessState) -> SessionInfo {
    SessionInfo {
        id: SessionId::new(id),
        address: None,
        name: name.map(str::to_owned),
        labels: BTreeMap::new(),
        command: vec!["/bin/sleep".into(), "30".into()],
        cwd: "/work".into(),
        cols: 80,
        rows: 24,
        created_at_ms: 1,
        process,
        status: AgentStatus {
            state: AgentState::Idle,
            app: None,
            message: None,
            updated_at_ms: 1,
            attention: None,
        },
        meta: SessionMeta::default(),
    }
}

fn running() -> ProcessState {
    ProcessState::Running { pid: 10 }
}

fn exited(code: Option<i32>, signal: Option<&str>) -> ProcessState {
    ProcessState::Exited {
        exit_code: code,
        signal: signal.map(str::to_owned),
        exited_at_ms: 5,
    }
}

fn record(id: &str, name: Option<&str>, process: ProcessState) -> SessionRecord {
    let mut rec = SessionRecord::from_spawn(&info(id, name, running()), 1);
    rec.process = process;
    rec.meta.agent_kind = Some(AgentKind::Claude);
    rec
}

fn recovery(id: &str, manual: bool, interrupted: bool) -> RecoveryRecord {
    let mut rec = RecoveryRecord::from_spawn(&info(id, None, running()), Some(1), None, 1);
    rec.manual_terminated = manual;
    rec.interrupted_by_daemon = interrupted;
    rec.exited_cleanly = !manual && !interrupted;
    rec
}

fn team(lead: &str, members: &[&str]) -> TeamRecord {
    TeamRecord {
        schema_version: 1,
        team_id: "crew-000001".into(),
        name: "Crew".into(),
        lead_session_id: Some(SessionId::new(lead)),
        member_session_ids: members.iter().map(|m| SessionId::new(*m)).collect(),
        cwd: "/work".into(),
        created_at_ms: 1,
        archived_at_ms: None,
        notes: None,
    }
}

#[test]
fn classify_prefers_live_then_manual_then_interrupted() {
    let done = record("a", None, exited(Some(0), None));
    assert_eq!(
        classify_member_end(&done, None, Some(&info("a", None, running()))),
        MemberEnd::Running
    );
    assert_eq!(
        classify_member_end(&done, Some(&recovery("a", true, false)), None),
        MemberEnd::ManualStop
    );
    assert_eq!(
        classify_member_end(&done, Some(&recovery("a", false, true)), None),
        MemberEnd::Interrupted
    );
    assert_eq!(
        classify_member_end(&done, Some(&recovery("a", false, false)), None),
        MemberEnd::Exited
    );
    let removed = SessionRecord {
        removed_at_ms: Some(9),
        ..done.clone()
    };
    assert_eq!(
        classify_member_end(&removed, None, None),
        MemberEnd::ManualStop
    );
}

#[test]
fn classify_without_recovery_treats_signals_as_involuntary() {
    let lost = record("a", None, running()).mark_lost(7, "daemon restarted");
    assert_eq!(
        classify_member_end(&lost, None, None),
        MemberEnd::Interrupted
    );
    let unfinished = record("a", None, running());
    assert_eq!(
        classify_member_end(&unfinished, None, None),
        MemberEnd::Interrupted
    );
    let shutdown = record("a", None, exited(None, Some("SIGKILL")));
    assert_eq!(
        classify_member_end(&shutdown, None, None),
        MemberEnd::Exited
    );
    let crashed = record("a", None, exited(Some(1), None));
    assert_eq!(classify_member_end(&crashed, None, None), MemberEnd::Exited);
}

#[test]
fn ordered_members_puts_lead_first_and_dedupes() {
    let t = team("l", &["w1", "l", "w2", "w1"]);
    let order: Vec<(String, bool)> = ordered_members(&t)
        .into_iter()
        .map(|(id, lead)| (id.as_str().to_owned(), lead))
        .collect();
    assert_eq!(
        order,
        vec![
            ("l".into(), true),
            ("w1".into(), false),
            ("w2".into(), false)
        ]
    );
}

#[test]
fn plan_revives_interrupted_and_skips_running_manual_missing_and_unknown() {
    let t = team("lead", &["lead", "lost", "killed", "gone", "live", "ghost"]);
    let mut gone = record("gone", None, running()).mark_lost(3, "x");
    gone.cwd = "/deleted".into();
    let records = vec![
        record("lead", Some("lead"), running()).mark_lost(3, "x"),
        record("lost", None, running()).mark_lost(3, "x"),
        record("killed", None, exited(None, Some("SIGTERM"))),
        gone,
        record("live", None, running()),
    ];
    let recovery = vec![recovery("killed", true, false)];
    let live = vec![info("live", None, running())];
    let inputs = ReviveInputs {
        team: &t,
        records: &records,
        recovery: &recovery,
        live: &live,
    };
    let plan = plan_team_revive(&inputs, |dir| dir != "/deleted");
    let revived: Vec<&str> = plan.revive.iter().map(|c| c.old_id.as_str()).collect();
    assert_eq!(revived, vec!["lead", "lost"]);
    assert!(plan.revive[0].is_lead);
    let skipped: Vec<(&str, SkipReason)> = plan
        .skipped
        .iter()
        .map(|(id, reason)| (id.as_str(), *reason))
        .collect();
    assert_eq!(
        skipped,
        vec![
            ("killed", SkipReason::ManuallyStopped),
            ("gone", SkipReason::FolderMissing),
            ("live", SkipReason::AlreadyRunning),
            ("ghost", SkipReason::NoRecord),
        ]
    );
}

#[test]
fn plan_renames_members_whose_name_is_taken_but_reuses_their_own_exited_entry() {
    let t = team("a", &["a", "b", "c"]);
    let records = vec![
        record("a", Some("dup"), exited(Some(0), None)),
        record("b", Some("dup"), exited(Some(0), None)),
        record("c", Some("busy"), exited(Some(0), None)),
    ];
    let live = vec![
        info("a", Some("dup"), exited(Some(0), None)),
        info("z", Some("busy"), running()),
    ];
    let inputs = ReviveInputs {
        team: &t,
        records: &records,
        recovery: &[],
        live: &live,
    };
    let plan = plan_team_revive(&inputs, |_| true);
    let names: Vec<Option<&str>> = plan.revive.iter().map(|c| c.name.as_deref()).collect();
    assert_eq!(
        names,
        vec![Some("dup"), Some("dup-revived"), Some("busy-revived")]
    );
    assert!(plan.revive[0].remove_exited_entry);
    assert!(!plan.revive[1].remove_exited_entry);
}

#[test]
fn free_revive_name_counts_up_and_ignores_blank_names() {
    let taken: HashSet<String> = ["w", "w-revived"].iter().map(|s| s.to_string()).collect();
    assert_eq!(
        free_revive_name(Some("w"), &taken).as_deref(),
        Some("w-revived-2")
    );
    assert_eq!(free_revive_name(Some("  "), &taken), None);
    assert_eq!(free_revive_name(None, &taken), None);
}

#[test]
fn revive_parent_remaps_parent_then_falls_back_to_lead() {
    let mut rec = record("w", None, exited(Some(0), None));
    rec.meta.parent_session_id = Some(SessionId::new("old-lead"));
    let candidate = ReviveCandidate {
        old_id: SessionId::new("w"),
        is_lead: false,
        record: rec,
        name: None,
        remove_exited_entry: false,
    };
    let lead = SessionId::new("new-lead");
    let mut remap = HashMap::new();
    assert_eq!(
        revive_parent(&candidate, &remap, Some(&lead)),
        Some(lead.clone())
    );
    remap.insert(SessionId::new("old-lead"), SessionId::new("mapped"));
    assert_eq!(
        revive_parent(&candidate, &remap, Some(&lead)),
        Some(SessionId::new("mapped"))
    );
    let as_lead = ReviveCandidate {
        is_lead: true,
        ..candidate
    };
    assert_eq!(revive_parent(&as_lead, &remap, Some(&lead)), None);
}

#[test]
fn summary_banner_reports_starts_skips_and_first_failure() {
    let plan = TeamRevivePlan {
        revive: Vec::new(),
        skipped: vec![
            (SessionId::new("a"), SkipReason::ManuallyStopped),
            (SessionId::new("b"), SkipReason::ManuallyStopped),
            (SessionId::new("c"), SkipReason::FolderMissing),
        ],
    };
    let mut summary = ReviveSummary::from_plan(&plan);
    summary.started = 1;
    summary.failures.push("w: duplicate".into());
    assert_eq!(summary.skipped_for(SkipReason::ManuallyStopped), 2);
    assert_eq!(
        summary.banner("Crew"),
        "Revived team Crew: 1 started, 2 skipped (manually stopped), \
         1 skipped (folder missing), 1 failed (w: duplicate)"
    );
    assert_eq!(
        ReviveSummary::default().banner("Crew"),
        "Revived team Crew: 0 started"
    );
}

#[test]
fn native_hash_revive_keeps_the_resolved_binary_path() {
    let mut rec = record("a", None, exited(Some(0), None));
    rec.command = vec!["/opt/tools/bin/claude".into(), "--model".into(), "x".into()];
    rec.meta.agent_kind = Some(AgentKind::Claude);
    rec.meta.agent_session_hash = Some("hash-1".into());
    let spec = build_revive_spawn_params(&rec, &AgentRegistry::builtin(), None, None, None);
    assert_eq!(
        spec.spawn_params.command,
        vec!["/opt/tools/bin/claude", "--resume", "hash-1"]
    );
    rec.command = vec!["/bin/zsh".into(), "-lc".into(), "claude".into()];
    let wrapped = build_revive_spawn_params(&rec, &AgentRegistry::builtin(), None, None, None);
    assert_eq!(wrapped.spawn_params.command[0], "claude");
}

fn child_of(id: &str, parent: &str, team_id: Option<&str>, process: ProcessState) -> SessionRecord {
    let mut rec = record(id, Some(id), process);
    rec.meta.parent_session_id = Some(SessionId::new(parent));
    rec.meta.team_id = team_id.map(str::to_owned);
    rec
}

fn signal_exit(at: u64) -> ProcessState {
    ProcessState::Exited {
        exit_code: None,
        signal: Some("SIGTERM".into()),
        exited_at_ms: at,
    }
}

#[test]
fn unregistered_sessions_include_tagged_and_descendants_but_not_other_teams() {
    let t = team("lead", &["lead"]);
    let records = vec![
        record("lead", Some("lead"), exited(Some(0), None)),
        child_of("kid", "lead", None, exited(Some(0), None)),
        child_of("grandkid", "kid", None, exited(Some(0), None)),
        child_of(
            "tagged",
            "elsewhere",
            Some("crew-000001"),
            exited(Some(0), None),
        ),
        child_of(
            "foreign",
            "lead",
            Some("other-000002"),
            exited(Some(0), None),
        ),
        child_of("stranger", "nobody", None, exited(Some(0), None)),
    ];
    let inputs = ReviveInputs {
        team: &t,
        records: &records,
        recovery: &[],
        live: &[],
    };
    let ids: Vec<&str> = unregistered_team_sessions(&inputs)
        .iter()
        .map(|r| r.id.as_str())
        .collect();
    assert_eq!(ids, vec!["kid", "grandkid", "tagged"]);
}

#[test]
fn plan_revives_unregistered_children_that_went_down_with_the_team_only() {
    let down = 1_000_000;
    let t = team("lead", &["lead"]);
    let records = vec![
        record("lead", Some("lead"), signal_exit(down)),
        child_of("alive", "lead", None, signal_exit(down + 5)),
        child_of("lost", "lead", None, running()).mark_lost(down + 9, "restart"),
        child_of("killed", "lead", None, signal_exit(down)),
        child_of("finished", "lead", None, exited(Some(0), None)),
        child_of(
            "ancient",
            "lead",
            None,
            signal_exit(down - TEAM_DOWN_WINDOW_MS - 1),
        ),
    ];
    let recovery = vec![recovery("killed", true, false)];
    let inputs = ReviveInputs {
        team: &t,
        records: &records,
        recovery: &recovery,
        live: &[],
    };
    let plan = plan_team_revive(&inputs, |_| true);
    let revived: Vec<(&str, bool)> = plan
        .revive
        .iter()
        .map(|c| (c.old_id.as_str(), c.is_lead))
        .collect();
    assert_eq!(
        revived,
        vec![("lead", true), ("alive", false), ("lost", false)]
    );
    assert!(plan.skipped.is_empty());
}

fn shell(id: &str, command: &[&str]) -> SessionRecord {
    let mut rec = record(id, Some(id), running()).mark_lost(5, "restart");
    rec.meta.agent_kind = Some(AgentKind::Shell);
    rec.command = command.iter().map(|arg| (*arg).to_owned()).collect();
    rec
}

#[test]
fn interactive_shells_are_bare_shell_invocations_only() {
    let argv = |parts: &[&str]| parts.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>();
    for ok in [
        &["/bin/zsh"][..],
        &["zsh", "-l"],
        &["/opt/homebrew/bin/fish", "--login"],
        &["-bash", "-il"],
    ] {
        assert!(is_interactive_shell(&argv(ok)), "{ok:?}");
    }
    for plain in [
        &["/bin/sh", "-c", "cargo build"][..],
        &["cargo", "build"],
        &["./deploy.sh"],
        &["/bin/sleep", "30"],
        &["zsh", "script.zsh"],
        &[],
    ] {
        assert!(!is_interactive_shell(&argv(plain)), "{plain:?}");
    }
}

#[test]
fn plan_skips_plain_commands_but_revives_agents_and_interactive_shells() {
    let t = team("lead", &["lead", "login", "build"]);
    let mut lead = record("lead", Some("lead"), running()).mark_lost(5, "restart");
    lead.meta.agent_kind = None;
    lead.command = vec!["/usr/local/bin/codex".into()];
    let mut records = vec![
        lead,
        shell("login", &["/bin/zsh", "-l"]),
        shell("build", &["cargo", "build"]),
        child_of("deploy", "lead", None, signal_exit(5)),
    ];
    records[3].meta.agent_kind = Some(AgentKind::Shell);
    records[3].command = vec!["./deploy.sh".into()];
    let inputs = ReviveInputs {
        team: &t,
        records: &records,
        recovery: &[],
        live: &[],
    };
    let plan = plan_team_revive(&inputs, |_| true);
    let revived: Vec<&str> = plan.revive.iter().map(|c| c.old_id.as_str()).collect();
    assert_eq!(revived, vec!["lead", "login"]);
    let skipped: Vec<(&str, SkipReason)> = plan
        .skipped
        .iter()
        .map(|(id, reason)| (id.as_str(), *reason))
        .collect();
    assert_eq!(
        skipped,
        vec![
            ("build", SkipReason::NotAgent),
            ("deploy", SkipReason::NotAgent)
        ]
    );
    let mut summary = ReviveSummary::from_plan(&plan);
    summary.started = 2;
    assert_eq!(
        summary.banner("Crew"),
        "Revived team Crew: 2 started, 2 skipped (command, not an agent); lead: no saved conversation, started fresh"
    );
}

#[test]
fn banner_groups_members_that_started_fresh() {
    let summary = ReviveSummary {
        started: 2,
        fresh: vec!["planner".into(), "coder".into()],
        ..ReviveSummary::default()
    };
    assert_eq!(
        summary.banner("Crew"),
        "Revived team Crew: 2 started; planner, coder: no saved conversation, started fresh"
    );
}
