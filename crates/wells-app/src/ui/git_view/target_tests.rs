use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gpui::{Entity, TestAppContext, VisualTestContext};
use wells_protocol::{
    AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, ProcessState, SessionId, SessionInfo, SessionMeta,
};

use super::super::WellsAppView;
use super::test_support::{Fixture, add_team, bounds, run, settle, use_folder};
use super::{GitTarget, TargetRule};

fn lone_session(view: &Entity<WellsAppView>, cx: &mut VisualTestContext, cwd: &Path) {
    let session = SessionInfo {
        id: SessionId::new("s-lone"),
        address: None,
        name: Some("shell".to_owned()),
        labels: BTreeMap::new(),
        command: vec!["/bin/sh".to_owned()],
        cwd: cwd.display().to_string(),
        cols: DEFAULT_COLS,
        rows: DEFAULT_ROWS,
        created_at_ms: 1_000,
        process: ProcessState::Running { pid: 1 },
        status: AgentStatus::default(),
        meta: SessionMeta::default(),
    };
    view.update(cx, |v, _| {
        v.state.daemon_connected = true;
        v.state.apply_sessions(vec![session]);
        v.state
            .layout
            .assign_session_to_focused(Some("s-lone".to_owned()));
    });
    settle(cx);
}

fn resolved(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> GitTarget {
    view.read_with(cx, |v, _| v.git_view_resolve())
        .expect("a target")
}

fn same(a: &str, b: &Path) -> bool {
    PathBuf::from(a).canonicalize().ok() == b.canonicalize().ok()
}

#[gpui::test]
fn the_space_folder_wins_over_a_focused_sessions_cwd(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let repo = fixture.repo("space");
    let elsewhere = fixture.repo("elsewhere");
    let (view, cx) = fixture.open(cx);
    use_folder(&view, cx, &repo);
    lone_session(&view, cx, &elsewhere);
    assert_eq!(
        view.read_with(cx, |v, _| v
            .state
            .layout
            .active_session_id()
            .map(str::to_owned)),
        Some("s-lone".to_owned())
    );
    run(&view, cx, "git.open_view", &[]).expect("open");
    let target = resolved(&view, cx);
    assert!(same(&target.dir, &repo), "{target:?}");
    assert!(matches!(target.rule, TargetRule::Space { .. }));
    assert!(target.describe().starts_with("Space folder"));
    let root = view.read_with(cx, |v, _| {
        v.panels.workbench.snapshot().map(|s| s.root.clone())
    });
    assert!(root.is_some_and(|r| same(&r, &repo)));
}

#[gpui::test]
fn a_team_in_context_uses_its_folder_then_its_focused_worktree(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let team_repo = fixture.repo("team");
    let space = fixture.repo("space-folder");
    let worktree = fixture.sandbox.root_dir().join("team-wt");
    let path = worktree.display().to_string();
    fixture.git(&team_repo, &["worktree", "add", "-q", "-b", "wt", &path]);
    let (view, cx) = fixture.open(cx);
    use_folder(&view, cx, &space);
    add_team(&view, cx, &team_repo.display().to_string());
    view.update(cx, |v, _| {
        v.state
            .layout
            .assign_session_to_focused(Some("s-git".to_owned()));
    });
    run(&view, cx, "git.open_view", &[]).expect("open");
    let target = resolved(&view, cx);
    assert!(same(&target.dir, &team_repo), "{target:?}");
    assert_eq!(
        target.rule,
        TargetRule::Team {
            name: "Git Team".to_owned(),
            worktree: false
        }
    );
    assert!(target.describe().starts_with("Team Git Team: "));

    view.update(cx, |v, _| {
        let session = v
            .state
            .sessions
            .iter_mut()
            .find(|s| s.id.as_str() == "s-git");
        session.expect("member").meta.worktree_path = Some(path.clone());
    });
    let target = resolved(&view, cx);
    assert!(same(&target.dir, &worktree), "{target:?}");
    assert!(matches!(
        target.rule,
        TargetRule::Team { worktree: true, .. }
    ));
}

#[gpui::test]
fn the_empty_state_names_the_rule_and_can_set_the_space_folder(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let repo = fixture.repo("target");
    let plain = fixture.sandbox.root_dir().join("home-like");
    std::fs::create_dir_all(&plain).expect("plain");
    let (view, cx) = fixture.open(cx);
    use_folder(&view, cx, &plain);
    run(&view, cx, "git.open_view", &[]).expect("open");
    let shown = view
        .read_with(cx, |v, _| v.panels.workbench.not_repo.clone())
        .expect("not a repo");
    assert!(matches!(shown.target.rule, TargetRule::Space { .. }));
    assert!(
        shown.target.describe().starts_with("Space folder"),
        "{}",
        shown.target.describe()
    );
    assert!(bounds("git-not-repo-path").is_some() && bounds("git-set-space-folder").is_some());

    let dir = repo.display().to_string();
    view.update(cx, |v, cx| v.set_space_git_folder(dir.clone(), cx));
    settle(cx);
    let folder = view.read_with(cx, |v, _| v.state.layout.active_space().default_cwd.clone());
    assert_eq!(folder, Some(dir));
    assert!(bounds("git-not-repo").is_none() && bounds("git-graph").is_some());
}

fn panel_dir(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |v, _| v.panels.git.dir.clone())
}

fn editor_target(fixture: &Fixture) -> String {
    let file = fixture.bin().join("code.args");
    let args = wells_test_harness::wait_for_file(&file, std::time::Duration::from_secs(5));
    std::fs::remove_file(&file).expect("reset");
    args.expect("recorded").trim().to_owned()
}

#[gpui::test]
fn the_git_popup_and_cmd_shift_e_follow_the_same_folder_rule(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let space = fixture.repo("space-dock");
    let elsewhere = fixture.repo("shell-cwd");
    let team_repo = fixture.repo("team-dock");
    fixture.fake("code", "exit 0");
    let (view, cx) = fixture.open(cx);
    use_folder(&view, cx, &space);
    lone_session(&view, cx, &elsewhere);
    cx.simulate_keystrokes("cmd-shift-e");
    settle(cx);
    assert!(
        same(&editor_target(&fixture), &space),
        "⌘⇧E opens the Space folder"
    );
    assert!(panel_dir(&view, cx).is_some_and(|d| same(&d, &space)));
    assert!(bounds("tool-popup").is_some() && bounds("git-view").is_some());

    add_team(&view, cx, &team_repo.display().to_string());
    view.update(cx, |v, _| {
        v.state
            .layout
            .assign_session_to_focused(Some("s-git".to_owned()));
    });
    settle(cx);
    assert!(panel_dir(&view, cx).is_some_and(|d| same(&d, &team_repo)));
    cx.simulate_keystrokes("cmd-shift-e");
    settle(cx);
    assert!(
        same(&editor_target(&fixture), &team_repo),
        "the focused team's folder"
    );
    let label = view.read_with(cx, |v, _| v.git_folder_target().map(|t| t.describe()));
    assert!(label.is_ok_and(|l| l.starts_with("Team Git Team: ")));
}
