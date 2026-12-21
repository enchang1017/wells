use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{Entity, TestAppContext, VisualTestContext};

use super::super::WellsAppView;
use super::test_support::{
    Fixture, bounds, click, index_of, pending, report, run, settle, use_folder,
};
use super::{GitMode, Pending};

fn mode(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> GitMode {
    view.read_with(cx, |v, _| v.panels.workbench.mode)
}

fn graph_shown() -> bool {
    bounds("git-graph").is_some() && bounds("git-sidebar").is_some()
}

fn changes_shown() -> bool {
    bounds("git-changes").is_some() && bounds("git-changes-lists").is_some()
}

fn dirty_repo(fixture: &Fixture, name: &str) -> PathBuf {
    let repo = fixture.repo(name);
    let edited: String = (0..30)
        .map(|i| match i {
            1 => "line 1 top\n".to_owned(),
            27 => "line 27 bottom\n".to_owned(),
            _ => format!("line {i}\n"),
        })
        .collect();
    std::fs::write(repo.join("a.txt"), edited).expect("edit");
    std::fs::write(repo.join("new.txt"), "n\n").expect("new");
    repo
}

fn open_on<'a>(
    fixture: &Fixture,
    cx: &'a mut TestAppContext,
    repo: &Path,
) -> (Entity<WellsAppView>, &'a mut VisualTestContext) {
    let (view, cx) = fixture.open(cx);
    use_folder(&view, cx, repo);
    run(&view, cx, "git.open_view", &[]).expect("open");
    (view, cx)
}

#[gpui::test]
fn the_mode_toggle_swaps_graph_and_changes_and_is_kept_across_reopen(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let repo = dirty_repo(&fixture, "modes");
    let (view, cx) = open_on(&fixture, cx, &repo);
    assert_eq!(mode(&view, cx), GitMode::Graph);
    assert!(graph_shown() && !changes_shown());
    assert!(bounds("git-mode-graph").is_some() && bounds("git-mode-changes").is_some());

    click(cx, "git-mode-changes");
    assert_eq!(mode(&view, cx), GitMode::Changes);
    assert!(changes_shown() && !graph_shown());
    assert!(bounds("git-detail").is_none(), "no commit detail column");
    assert!(bounds("git-changes-placeholder").is_some());
    assert!(bounds("git-commit").is_some() && bounds("git-summary").is_some());

    click(cx, "close-workspace-surface");
    assert!(view.read_with(cx, |v, _| !v.git_view_open()));
    cx.simulate_keystrokes("cmd-shift-g");
    settle(cx);
    assert_eq!(
        mode(&view, cx),
        GitMode::Changes,
        "the mode survives reopen"
    );
    assert!(changes_shown());

    click(cx, "git-mode-graph");
    assert!(graph_shown() && !changes_shown());
    assert!(
        bounds("git-wip-changes").is_some(),
        "the WIP row links to Changes"
    );
    click(cx, "git-wip-changes");
    assert_eq!(mode(&view, cx), GitMode::Changes);
}

fn stage_and_diff_in_changes(
    fixture: &Fixture,
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    repo: &Path,
) {
    let new = index_of(view, cx, false, "new.txt");
    click(cx, &format!("git-stage-{new}"));
    assert_eq!(index_of(view, cx, true, "new.txt"), 0);
    click(cx, "git-unstage-0");
    index_of(view, cx, false, "new.txt");
    let a = index_of(view, cx, false, "a.txt");
    click(cx, &format!("git-change-{a}"));
    assert!(
        bounds("git-wb-diff").is_some() && changes_shown(),
        "the diff fills the right side"
    );
    assert!(bounds("git-changes-placeholder").is_none());
    click(cx, "git-hunk-1");
    let cached = fixture.git(repo, &["diff", "--cached", "--", "a.txt"]);
    assert!(
        cached.contains("+line 27 bottom") && !cached.contains("line 1 top"),
        "{cached}"
    );
    let a = index_of(view, cx, false, "a.txt");
    click(cx, &format!("git-discard-{a}"));
    assert!(
        matches!(pending(view, cx), Some(Pending::Discard(_))),
        "discard asks first"
    );
    click(cx, "git-pending-cancel");
    assert!(
        fixture
            .git(repo, &["diff", "--", "a.txt"])
            .contains("line 1 top")
    );
}

#[gpui::test]
fn changes_mode_stages_unstages_diffs_and_commits_on_a_sandbox_repo(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let repo = dirty_repo(&fixture, "changes");
    let (view, cx) = fixture.open(cx);
    use_folder(&view, cx, &repo);
    run(&view, cx, "git.show_changes", &[]).expect("show changes");
    assert!(view.read_with(cx, |v, _| v.git_view_open()));
    assert_eq!(mode(&view, cx), GitMode::Changes);
    assert!(changes_shown());
    stage_and_diff_in_changes(&fixture, &view, cx, &repo);

    click(cx, "git-stage-all");
    assert!(view.read_with(cx, |v, _| {
        v.panels
            .workbench
            .status()
            .is_some_and(|s| s.unstaged.is_empty())
    }));
    click(cx, "git-summary");
    cx.simulate_input("From changes mode");
    settle(cx);
    click(cx, "git-commit");
    let done = report(&view, cx);
    assert!(done.ok, "{done:?}");
    assert_eq!(
        fixture.git(&repo, &["log", "-1", "--format=%s"]),
        "From changes mode"
    );
    assert!(fixture.git(&repo, &["status", "--porcelain"]).is_empty());
    assert!(
        bounds("git-changes-placeholder").is_some(),
        "clean tree placeholder"
    );

    run(&view, cx, "git.show_graph", &[]).expect("show graph");
    assert_eq!(mode(&view, cx), GitMode::Graph);
    assert!(graph_shown());
    for id in ["git.show_graph", "git.show_changes"] {
        assert!(crate::keymap::ActionRegistry::by_id(id).is_some(), "{id}");
    }
}

fn assert_repo_buttons_are_inert(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) {
    for selector in [
        "git-push",
        "git-pull",
        "git-fetch",
        "git-branch",
        "git-stash",
        "git-create-pr",
    ] {
        assert!(bounds(selector).is_some(), "{selector} is shown");
        click(cx, selector);
        let idle = view.read_with(cx, |v, _| {
            let bench = &v.panels.workbench;
            bench.pending.is_none()
                && bench.prompt.is_none()
                && bench.pull_menu.is_none()
                && bench.running.is_none()
                && bench.preparing.is_none()
                && bench.report.is_none()
        });
        assert!(idle, "{selector} does nothing outside a repository");
    }
}

#[gpui::test]
fn a_folder_that_is_not_a_repo_names_the_path_and_offers_space_repos(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let repo = fixture.repo("elsewhere");
    let plain = fixture.sandbox.root_dir().join("plain");
    std::fs::create_dir_all(&plain).expect("plain");
    let (view, cx) = fixture.open(cx);
    view.update(cx, |v, _| {
        let cwd = Some(repo.display().to_string());
        v.state.layout.create_space("Elsewhere", None, cwd);
        v.state.layout.select_space(0);
    });
    use_folder(&view, cx, &plain);
    run(&view, cx, "git.open_view", &[]).expect("open");

    assert!(bounds("git-not-repo").is_some() && bounds("git-not-repo-path").is_some());
    assert!(bounds("git-view-note").is_none(), "no raw git stderr");
    let shown = view
        .read_with(cx, |v, _| v.panels.workbench.not_repo.clone())
        .expect("not a repo");
    assert_eq!(shown.target.dir, plain.display().to_string());
    assert_eq!(shown.repos.len(), 1);
    assert_eq!(shown.repos[0].space, "Elsewhere");
    assert!(bounds("git-choose-folder").is_some());
    assert_repo_buttons_are_inert(&view, cx);

    click(cx, "git-space-repo-0");
    let root = view.read_with(cx, |v, _| {
        v.panels.workbench.snapshot().map(|s| s.root.clone())
    });
    assert_eq!(
        root.map(|r| PathBuf::from(r).canonicalize().expect("c")),
        Some(repo.canonicalize().expect("c"))
    );
    assert!(bounds("git-not-repo").is_none() && graph_shown());
}

#[gpui::test]
fn focusing_the_git_dock_panel_only_flashes_its_banner(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let repo = fixture.repo("banner");
    let (view, cx) = fixture.open(cx);
    use_folder(&view, cx, &repo);
    run(&view, cx, "panel.focus", &[("panel", "git")]).expect("focus git");
    run(&view, cx, "panel.focus", &[("panel", "git")]).expect("focus git again");
    let banner = view.read_with(cx, |v, _| v.state.status_banner.clone());
    assert_eq!(banner.as_deref(), Some("Showing Git Changes"));
    click(cx, "git-open-full-view");
    let later = Instant::now() + Duration::from_secs(5);
    let expired = view.update(cx, |v, _| v.state.expire_banner(later));
    assert!(expired, "the transient banner expires");
    assert!(view.read_with(cx, |v, _| v.git_view_open()
        && v.state.status_banner.is_none()));
}

fn banner(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |v, _| v.state.status_banner.clone())
}

#[gpui::test]
fn confirm_hints_leave_with_their_dialog_and_successes_only_flash(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let repo = dirty_repo(&fixture, "hints");
    let (view, cx) = open_on(&fixture, cx, &repo);
    let head = fixture.git(&repo, &["rev-parse", "HEAD"]);
    run(&view, cx, "git.reset", &[("sha", &head), ("mode", "hard")]).expect("asks");
    assert!(banner(&view, cx).is_some_and(|b| b.ends_with("needs a Confirm click")));
    click(cx, "git-pending-cancel");
    assert_eq!(pending(&view, cx), None);
    assert_eq!(
        banner(&view, cx),
        None,
        "closing the confirm clears its hint"
    );

    run(&view, cx, "git.reset", &[("sha", &head), ("mode", "hard")]).expect("asks");
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert_eq!(banner(&view, cx), None, "Esc clears it too");

    run(&view, cx, "git.stage", &[]).expect("stage");
    assert!(report(&view, cx).ok);
    assert!(banner(&view, cx).is_some());
    let later = Instant::now() + Duration::from_secs(5);
    assert!(view.update(cx, |v, _| v.state.expire_banner(later)));
    assert_eq!(banner(&view, cx), None, "a success message fades");
}
