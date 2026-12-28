use std::collections::{BTreeMap, BTreeSet, HashMap};

use wells_protocol::{
    AgentKind, AgentStatus, ProcessState, SessionId, SessionInfo, SessionMeta,
    SessionPreserveResult,
};

use super::ui_state::preserving_text;
use super::*;
use crate::layout::{PaneId, SplitNode, WorkspaceLayout};

fn session(id: &str, name: Option<&str>, agent: Option<AgentKind>) -> SessionInfo {
    SessionInfo {
        id: SessionId::new(id),
        address: Some(format!("t-{id}")),
        name: name.map(str::to_owned),
        labels: BTreeMap::new(),
        command: vec!["/bin/zsh".to_owned()],
        cwd: "/start".to_owned(),
        cols: 80,
        rows: 24,
        created_at_ms: 1,
        process: ProcessState::Running { pid: 10 },
        status: AgentStatus::default(),
        meta: SessionMeta {
            agent_kind: agent,
            ..SessionMeta::default()
        },
    }
}

fn preserve(id: &str, preserved: bool, cwd: &str, command: Option<&str>) -> SessionPreserveResult {
    SessionPreserveResult {
        session_id: SessionId::new(id),
        address: None,
        name: None,
        preserved,
        last_cwd: cwd.to_owned(),
        recovery_command: command.map(str::to_owned),
        recovery_source: None,
        manual_terminated: false,
        recovered_from_session_id: None,
        warnings: Vec::new(),
    }
}

fn candidate(id: &str, preserved: bool) -> RestartCandidate {
    RestartCandidate {
        session_id: id.to_owned(),
        label: format!("s-{id}"),
        agent: None,
        resumes: false,
        preserved,
        last_cwd: "/w".to_owned(),
    }
}

fn target(id: &str) -> RestartTarget {
    RestartTarget {
        session_id: id.to_owned(),
        label: format!("s-{id}"),
    }
}

#[test]
fn agent_with_known_resume_says_conversation_resumes() {
    let info = session("a1", Some("lead"), Some(AgentKind::Claude));
    let pres = preserve("a1", false, "/repo/sub", Some("claude --resume x"));
    let c = RestartCandidate::from_session(&info, Some(&pres));
    assert!(c.resumes);
    assert_eq!(c.note(), "conversation resumes");
    assert_eq!(c.label, "lead");
}

#[test]
fn agent_hash_alone_counts_as_resumable() {
    let mut info = session("a2", None, Some(AgentKind::Codex));
    info.meta.agent_session_hash = Some("abc".into());
    let c = RestartCandidate::from_session(&info, None);
    assert!(c.resumes);
}

#[test]
fn agent_without_resume_starts_a_new_conversation_in_last_dir() {
    let info = session("a3", None, Some(AgentKind::Claude));
    let pres = preserve("a3", false, "/repo/deep", None);
    let c = RestartCandidate::from_session(&info, Some(&pres));
    assert_eq!(c.note(), "agent starts a new conversation in /repo/deep");
}

#[test]
fn shell_reopens_in_last_dir_and_names_the_program_loss() {
    let info = session("s1", None, None);
    let pres = preserve("s1", true, "/live/dir", None);
    let c = RestartCandidate::from_session(&info, Some(&pres));
    assert!(c.preserved);
    assert_eq!(c.note(), "reopens in /live/dir; the running program ends");
}

#[test]
fn shell_agent_kind_is_treated_as_a_shell() {
    let info = session("s2", None, Some(AgentKind::Shell));
    let c = RestartCandidate::from_session(&info, None);
    assert_eq!(c.agent, None);
    assert_eq!(c.last_cwd, "/start");
}

#[test]
fn label_falls_back_to_address_then_short_id() {
    let mut info = session("0123456789abcdef", None, None);
    assert_eq!(session_label(&info), "t-0123456789abcdef");
    info.address = None;
    assert_eq!(session_label(&info), "01234567");
}

#[test]
fn exited_sessions_are_not_running() {
    let mut info = session("x", None, None);
    assert!(is_running(&info));
    info.process = ProcessState::Exited {
        exit_code: Some(0),
        signal: None,
        exited_at_ms: 2,
    };
    assert!(!is_running(&info));
}

#[test]
fn every_session_is_checked_by_default() {
    let sel = RestartSelection::new(vec![candidate("a", false), candidate("b", true)]);
    assert!(sel.is_checked("a") && sel.is_checked("b"));
    let req = sel.request();
    assert_eq!(req.enable, vec![target("a")]);
    assert_eq!(req.keep, vec![target("a"), target("b")]);
    assert!(req.disable.is_empty() && req.skipped.is_empty());
}

#[test]
fn toggling_returns_a_new_selection_and_twice_restores() {
    let sel = RestartSelection::new(vec![candidate("a", false)]);
    let off = sel.toggled("a");
    assert!(sel.is_checked("a"));
    assert!(!off.is_checked("a"));
    assert!(off.toggled("a").is_checked("a"));
}

#[test]
fn unchecked_already_preserved_session_is_turned_off() {
    let sel = RestartSelection::new(vec![candidate("a", true), candidate("b", false)])
        .toggled("a")
        .toggled("b");
    let req = sel.request();
    assert_eq!(req.disable, vec![target("a")]);
    assert!(req.enable.is_empty() && req.keep.is_empty());
    assert_eq!(req.skipped, vec![target("a"), target("b")]);
}

#[test]
fn empty_selection_is_a_plain_confirm() {
    let req = RestartSelection::new(Vec::new()).request();
    assert_eq!(req, RestartRequest::default());
}

#[test]
fn button_only_for_local_links_with_a_warning() {
    assert!(restart_offered(
        LinkKind::Local,
        Some("Daemon is a different build")
    ));
    assert!(!restart_offered(
        LinkKind::Remote,
        Some("box: Daemon is a different build")
    ));
    assert!(!restart_offered(LinkKind::Local, None));
    assert!(!restart_offered(LinkKind::Local, Some("  ")));
}

#[test]
fn recovered_lineage_maps_old_to_new_and_reports_lost() {
    let lineage = vec![
        ("new-a".to_owned(), Some("a".to_owned())),
        ("other".to_owned(), None),
    ];
    let (restored, lost) = match_recovered(&[target("a"), target("b")], &lineage);
    assert_eq!(
        restored,
        vec![Restored {
            label: "s-a".into(),
            old_id: "a".into(),
            new_id: "new-a".into()
        }]
    );
    assert_eq!(lost, vec![target("b")]);
}

#[test]
fn backend_pane_targets_follow_the_remap_and_drop_lost_sessions() {
    let desired = HashMap::from([
        (PaneId(1), "a".to_owned()),
        (PaneId(2), "b".to_owned()),
        (PaneId(3), "untouched".to_owned()),
    ]);
    let remap = BTreeMap::from([("a".to_owned(), "new-a".to_owned())]);
    let dropped = BTreeSet::from(["a".to_owned(), "b".to_owned()]);
    let next = remap_pane_targets(&desired, &remap, &dropped);
    assert_eq!(next.get(&PaneId(1)).map(String::as_str), Some("new-a"));
    assert!(!next.contains_key(&PaneId(2)));
    assert_eq!(next.get(&PaneId(3)).map(String::as_str), Some("untouched"));
    assert_eq!(desired.len(), 3);
}

#[test]
fn layout_remap_rebinds_local_panes_only() {
    let mut layout = WorkspaceLayout::default();
    let local_pane = layout.focused_pane_id();
    layout.assign_session_to_pane(local_pane, Some("a".into()));
    let mut remote = layout.spaces[0].clone();
    remote.machine = Some("box".into());
    remote.tabs[0].root = SplitNode::Leaf {
        pane_id: PaneId(999),
        session_id: Some("a".into()),
    };
    layout.spaces.push(remote);
    let remap = BTreeMap::from([("a".to_owned(), "new-a".to_owned())]);
    let changed = remap_local_panes(&mut layout, &remap);
    assert_eq!(changed, vec![local_pane]);
    assert_eq!(layout.session_for_pane(local_pane), Some("new-a"));
    assert_eq!(
        layout.spaces[1].tabs[0].root.session_for_pane(PaneId(999)),
        Some("a")
    );
}

#[test]
fn summary_counts_restored_and_lists_skipped_with_reason() {
    let report = RestartReport {
        restored: vec![Restored {
            label: "lead".into(),
            old_id: "a".into(),
            new_id: "b".into(),
        }],
        lost: vec![target("c")],
        skipped: vec![target("d")],
        version_warning: None,
    };
    assert_eq!(
        report.summary(),
        "Daemon restarted: 1 session restored. Not restored: s-d (not selected), s-c (the new \
         daemon did not recover it)."
    );
    assert_eq!(report.remap().get("a").map(String::as_str), Some("b"));
}

#[test]
fn summary_flags_a_daemon_that_is_still_mismatched() {
    let report = RestartReport {
        version_warning: Some("Daemon is a different build".into()),
        ..RestartReport::default()
    };
    let text = report.summary();
    assert!(text.starts_with("Daemon restarted: 0 sessions restored."));
    assert!(text.contains("another process may own the socket"));
}

#[test]
fn ui_flow_loading_confirm_running_finished() {
    let mut ui = DaemonRestartUi::default();
    assert!(ui.begin());
    assert!(ui.busy() && !ui.begin());
    ui.apply(DaemonRestartEvent::Candidates(Ok(vec![candidate(
        "a", false,
    )])));
    assert!(!ui.busy());
    ui.toggle("a");
    assert!(!ui.selection().expect("confirm").is_checked("a"));
    ui.toggle("a");
    let req = ui.confirm().expect("request");
    assert_eq!(req.enable, vec![target("a")]);
    assert_eq!(ui.progress(), Some("Preserving 1 session…"));
    ui.apply(DaemonRestartEvent::Progress("Stopping the daemon…".into()));
    assert_eq!(ui.progress(), Some("Stopping the daemon…"));
    let report = ui.apply(DaemonRestartEvent::Finished(RestartReport::default()));
    assert!(report.is_some());
    assert_eq!(ui.stage, RestartStage::Idle);
    assert_eq!(
        ui.result.as_deref(),
        Some("Daemon restarted: 0 sessions restored.")
    );
}

#[test]
fn ui_failure_returns_to_idle_with_the_error() {
    let mut ui = DaemonRestartUi::default();
    ui.begin();
    ui.apply(DaemonRestartEvent::Candidates(Ok(Vec::new())));
    ui.confirm();
    ui.apply(DaemonRestartEvent::Failed("Could not preserve x".into()));
    assert_eq!(ui.stage, RestartStage::Idle);
    assert_eq!(ui.result.as_deref(), Some("Could not preserve x"));
    ui.dismiss_result();
    assert!(ui.result.is_none());
}

#[test]
fn ui_cancel_and_stray_events_are_ignored_safely() {
    let mut ui = DaemonRestartUi::default();
    ui.apply(DaemonRestartEvent::Candidates(Ok(vec![candidate(
        "a", false,
    )])));
    assert_eq!(ui.stage, RestartStage::Idle);
    ui.apply(DaemonRestartEvent::Progress("late".into()));
    assert_eq!(ui.stage, RestartStage::Idle);
    assert!(ui.confirm().is_none());
    ui.begin();
    ui.cancel();
    assert_eq!(ui.stage, RestartStage::Idle);
}

#[test]
fn preserving_text_pluralizes() {
    assert_eq!(preserving_text(0), "Stopping the daemon…");
    assert_eq!(preserving_text(2), "Preserving 2 sessions…");
}
