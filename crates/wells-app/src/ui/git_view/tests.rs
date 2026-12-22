use std::path::{Path, PathBuf};

use gpui::{Entity, TestAppContext, VisualTestContext};
use wells_test_harness::write_script;

use super::super::WellsAppView;
use super::Pending;
use super::test_support::{
    Fixture, add_team, bounds, click, index_of, menu_entry, pending, report, right_click, row_of,
    run, selection, settle, use_folder,
};
use crate::review::{ChangeKind, FailureKind};

fn check_git_segment(view: &Entity<WellsAppView>, cx: &mut VisualTestContext, repo: &Path) {
    click(cx, "sidebar-team-name-team-g");
    assert!(
        bounds("team-Git-team-g").is_some(),
        "Git segment next to Workflow in the team view header"
    );
    click(cx, "team-Git-team-g");
    assert!(bounds("git-view").is_some());
    let state = selection(view, cx);
    assert_eq!(
        (state.surface.as_str(), state.surface_team.as_deref()),
        ("git", Some("team-g"))
    );
    let root = view.read_with(cx, |v, _| {
        v.panels.workbench.snapshot().map(|s| s.root.clone())
    });
    assert_eq!(
        root.map(PathBuf::from)
            .map(|p| p.canonicalize().expect("c")),
        Some(repo.canonicalize().expect("c"))
    );
    assert!(
        bounds("top-git-badge").is_some(),
        "badge counts changed files"
    );
    assert_eq!(view.read_with(cx, |v, _| v.changed_file_count()), Some(2));
    assert!(bounds("git-row-0").is_some(), "the WIP row tops the graph");
    assert!(
        bounds("git-change-0").is_some() && bounds("git-commit").is_some(),
        "the dirty tree selects the WIP row and shows the staging area"
    );
    assert!(bounds("git-sidebar").is_some() && bounds("git-detail").is_some());
}

fn check_toggles(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) {
    click(cx, "top-git");
    assert!(view.read_with(cx, |v, _| !v.git_view_open()));
    cx.simulate_keystrokes("cmd-shift-g");
    settle(cx);
    assert!(view.read_with(cx, |v, _| v.git_view_open()));
    cx.simulate_keystrokes("cmd-shift-g");
    settle(cx);
    assert!(view.read_with(cx, |v, _| !v.git_view_open()));

    assert!(
        !view.read_with(cx, |v, _| v.jira_available()),
        "no Jira config in the sandbox"
    );
    click(cx, "top-jira");
    assert!(view.read_with(cx, |v, _| v.panels.issues.open));
    view.update(cx, |v, _| v.panels.issues.close());

    settle(cx);
    assert!(view.read_with(cx, |v, _| v.tools.popup.is_none()));
    assert!(run(view, cx, "panel.focus", &[("panel", "git")]).is_err());
    run(view, cx, "git.open_view", &[]).expect("action");
    assert!(view.read_with(cx, |v, _| v.git_view_open()));
    assert!(bounds("tool-popup").is_some());
}

#[gpui::test]
fn git_segment_top_icons_and_cmd_shift_g_open_the_git_popup(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let repo = fixture.repo("app");
    std::fs::write(repo.join("new.txt"), "n\n").expect("new");
    std::fs::write(repo.join("a.txt"), "changed\n").expect("edit");
    let (view, cx) = fixture.open(cx);
    use_folder(&view, cx, &repo);
    add_team(&view, cx, &repo.display().to_string());
    check_git_segment(&view, cx, &repo);
    check_toggles(&view, cx);
}

fn stage_file_and_hunk(
    fixture: &Fixture,
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    repo: &Path,
) {
    let new = index_of(view, cx, false, "new.txt");
    click(cx, &format!("git-stage-{new}"));
    assert_eq!(index_of(view, cx, true, "new.txt"), 0);
    let a = index_of(view, cx, false, "a.txt");
    click(cx, &format!("git-change-{a}"));
    assert!(
        bounds("git-diff-back").is_some(),
        "the diff replaces the graph"
    );
    assert!(
        bounds("git-hunk-1").is_some(),
        "two hunks with stage buttons"
    );
    click(cx, "git-hunk-1");
    let cached = fixture.git(repo, &["diff", "--cached", "--", "a.txt"]);
    assert!(
        cached.contains("+line 27 bottom") && !cached.contains("line 1 top"),
        "{cached}"
    );
}

fn commit_with_cmd_enter(
    fixture: &Fixture,
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    repo: &Path,
) {
    click(cx, "git-summary");
    cx.simulate_input("Stage pieces");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("body line");
    cx.simulate_keystrokes("cmd-enter");
    settle(cx);
    let done = report(view, cx);
    assert!(done.ok && done.message.contains("Stage pieces"), "{done:?}");
    assert_eq!(
        fixture.git(repo, &["log", "-1", "--format=%B"]),
        "Stage pieces\n\nbody line"
    );
    assert!(
        fixture
            .git(repo, &["diff", "--", "a.txt"])
            .contains("line 1 top"),
        "first hunk stays unstaged"
    );
    assert!(
        view.read_with(cx, |v, _| v.panels.workbench.summary.is_empty()
            && v.panels.workbench.description.is_empty())
    );
}

fn hook_failure_amend_and_unstage_all(
    fixture: &Fixture,
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    repo: &Path,
) {
    write_script(
        &repo.join(".git/hooks"),
        "pre-commit",
        "echo 'pre-commit: trailing whitespace in a.txt' >&2\nexit 1",
    )
    .expect("hook");
    run(view, cx, "git.stage", &[]).expect("stage all");
    run(view, cx, "git.commit", &[("message", "Blocked")]).expect("commit starts");
    let failed = report(view, cx);
    assert_eq!(failed.kind, Some(FailureKind::Hook));
    assert!(bounds("git-report-output").is_some());
    assert!(
        failed.output.contains("trailing whitespace in a.txt"),
        "{}",
        failed.output
    );
    assert_eq!(
        fixture.git(repo, &["log", "--format=%s"]).lines().count(),
        2
    );
    let err = run(view, cx, "git.commit", &[("message", " ")]).expect_err("blank");
    assert!(err.message.contains("must not be empty"), "{}", err.message);
    click(cx, "git-diff-back");
    click(cx, "git-row-0");
    click(cx, "git-amend");
    assert!(view.read_with(cx, |v, _| v.panels.workbench.amend));
    click(cx, "git-unstage-all");
    assert!(view.read_with(cx, |v, _| {
        v.panels
            .workbench
            .status()
            .is_some_and(|s| s.staged.is_empty())
    }));
}

#[gpui::test]
fn files_and_hunks_stage_and_cmd_enter_commits_with_hooks_reported(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let repo = fixture.repo("stage");
    let edited: String = (0..30)
        .map(|i| match i {
            1 => "line 1 top\n".to_owned(),
            27 => "line 27 bottom\n".to_owned(),
            _ => format!("line {i}\n"),
        })
        .collect();
    std::fs::write(repo.join("a.txt"), edited).expect("edit");
    std::fs::write(repo.join("new.txt"), "n\n").expect("new");
    let (view, cx) = fixture.open(cx);
    use_folder(&view, cx, &repo);
    run(&view, cx, "git.open_view", &[]).expect("open");
    stage_file_and_hunk(&fixture, &view, cx, &repo);
    commit_with_cmd_enter(&fixture, &view, cx, &repo);
    hook_failure_amend_and_unstage_all(&fixture, &view, cx, &repo);
}

fn confirm_push(
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    fixture: &Fixture,
    remote: &Path,
) {
    run(view, cx, "git.push", &[]).expect("preview only");
    let Some(Pending::Push(preview)) = pending(view, cx) else {
        panic!("expected a push preview");
    };
    assert!(preview.set_upstream && preview.commits.len() == 1);
    assert!(bounds("git-push-command").is_some() && bounds("git-confirm").is_some());
    assert!(
        fixture.git(remote, &["for-each-ref"]).is_empty(),
        "nothing pushed before Confirm"
    );
    click(cx, "git-confirm");
    assert!(report(view, cx).ok);
    assert_eq!(fixture.git(remote, &["log", "--format=%s", "main"]), "seed");
}

fn confirm_pull_request(
    fixture: &Fixture,
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    repo: &Path,
) {
    fixture.git(repo, &["switch", "-q", "-c", "AB-7-docs"]);
    std::fs::write(repo.join("docs.txt"), "d\n").expect("docs");
    fixture.git(repo, &["add", "-A"]);
    fixture.git(repo, &["commit", "-q", "-m", "Write docs"]);
    fixture.git(repo, &["push", "-q", "-u", "origin", "AB-7-docs"]);
    fixture.git(
        repo,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/acme/app.git",
        ],
    );
    fixture.fake("gh", "echo https://github.com/acme/app/pull/9");
    run(view, cx, "git.create_pr", &[]).expect("form only");
    let Some(Pending::CreatePr(draft)) = pending(view, cx) else {
        panic!("expected a PR form");
    };
    assert_eq!(draft.title, "AB-7 Write docs");
    assert!(
        fixture.recorded("gh").is_empty(),
        "gh is not run before Confirm"
    );
    cx.simulate_input(" (v2)");
    click(cx, "git-confirm");
    let created = report(view, cx);
    assert!(
        created.ok && created.message.contains("pull/9"),
        "{created:?}"
    );
    assert!(
        fixture
            .recorded("gh")
            .contains("--title\nAB-7 Write docs (v2)\n"),
        "{}",
        fixture.recorded("gh")
    );
}

fn confirm_discard(view: &Entity<WellsAppView>, cx: &mut VisualTestContext, repo: &Path) {
    std::fs::write(repo.join("docs.txt"), "changed\n").expect("dirty");
    view.update(cx, |v, cx| v.reload_git_workbench(cx));
    settle(cx);
    run(view, cx, "git.discard", &[("file", "docs.txt")]).expect("asks");
    assert!(
        matches!(pending(view, cx), Some(Pending::Discard(ref c)) if c[0].kind == ChangeKind::Modified)
    );
    click(cx, "git-pending-cancel");
    assert_eq!(
        std::fs::read_to_string(repo.join("docs.txt")).expect("kept"),
        "changed\n"
    );
    click(cx, "git-row-0");
    let d = index_of(view, cx, false, "docs.txt");
    click(cx, &format!("git-discard-{d}"));
    click(cx, "git-confirm");
    assert_eq!(
        std::fs::read_to_string(repo.join("docs.txt")).expect("restored"),
        "d\n"
    );
}

#[gpui::test]
fn push_pr_discard_and_drops_only_run_after_an_in_app_confirm(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let remote = fixture.sandbox.root_dir().join("origin.git");
    std::fs::create_dir_all(&remote).expect("remote");
    fixture.git(&remote, &["init", "-q", "--bare", "-b", "main"]);
    let repo = fixture.repo("push");
    fixture.git(
        &repo,
        &["remote", "add", "origin", &remote.display().to_string()],
    );
    let (view, cx) = fixture.open(cx);
    use_folder(&view, cx, &repo);
    confirm_push(&view, cx, &fixture, &remote);
    confirm_pull_request(&fixture, &view, cx, &repo);
    confirm_discard(&view, cx, &repo);
}

fn history_and_branch_from_commit(
    fixture: &Fixture,
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    repo: &Path,
) {
    let second = row_of(view, cx, "second");
    click(cx, &format!("git-row-{second}"));
    click(cx, "git-file-0");
    let diff = view.read_with(cx, |v, _| {
        v.panels
            .workbench
            .diff
            .as_ref()
            .and_then(|d| d.patch.clone())
    });
    assert!(
        diff.and_then(Result::ok)
            .is_some_and(|p| p.hunks[0].lines == ["+b"])
    );
    click(cx, "git-diff-back");
    let seed = row_of(view, cx, "seed");
    right_click(cx, &format!("git-row-{seed}"));
    let entry = menu_entry(view, cx, "Create branch here…");
    click(cx, &entry);
    assert!(bounds("git-prompt").is_some());
    cx.simulate_input("topic");
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert_eq!(fixture.git(repo, &["branch", "--show-current"]), "topic");
    assert!(
        !repo.join("b.txt").exists(),
        "branched from the first commit"
    );
    std::fs::write(repo.join("t.txt"), "t\n").expect("t");
    fixture.git(repo, &["add", "-A"]);
    fixture.git(repo, &["commit", "-q", "-m", "topic work"]);
    run(view, cx, "git.switch_branch", &[("branch", "main")]).expect("switch");
    assert_eq!(fixture.git(repo, &["branch", "--show-current"]), "main");
}

fn delete_needs_a_second_confirm(
    fixture: &Fixture,
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    repo: &Path,
) {
    run(view, cx, "git.delete_branch", &[("name", "topic")]).expect("asks");
    click(cx, "git-confirm");
    assert_eq!(report(view, cx).kind, Some(FailureKind::NotMerged));
    assert!(
        matches!(
            pending(view, cx),
            Some(Pending::DeleteBranch { force: true, .. })
        ),
        "second confirm offers -D"
    );
    click(cx, "git-confirm");
    assert!(fixture.git(repo, &["branch", "--list", "topic"]).is_empty());
}

fn stash_and_drop(
    fixture: &Fixture,
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    repo: &Path,
) {
    std::fs::write(repo.join("a.txt"), "wip\n").expect("wip");
    view.update(cx, |v, cx| v.reload_git_workbench(cx));
    settle(cx);
    click(cx, "git-stash");
    assert!(
        fixture
            .git(repo, &["stash", "list"])
            .contains("WIP on main")
    );
    assert!(bounds("git-side-stash-0").is_some(), "the sidebar lists it");
    right_click(cx, "git-side-stash-0");
    let entry = menu_entry(view, cx, "Drop…");
    click(cx, &entry);
    assert!(matches!(pending(view, cx), Some(Pending::Op { .. })));
    click(cx, "git-confirm");
    assert!(fixture.git(repo, &["stash", "list"]).is_empty());
}

#[gpui::test]
fn history_branches_and_stashes_drive_real_git(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let repo = fixture.repo("tabs");
    std::fs::write(repo.join("b.txt"), "b\n").expect("b");
    fixture.git(&repo, &["add", "-A"]);
    fixture.git(&repo, &["commit", "-q", "-m", "second"]);
    let (view, cx) = fixture.open(cx);
    use_folder(&view, cx, &repo);
    run(&view, cx, "git.open_view", &[]).expect("open");
    history_and_branch_from_commit(&fixture, &view, cx, &repo);
    delete_needs_a_second_confirm(&fixture, &view, cx, &repo);
    stash_and_drop(&fixture, &view, cx, &repo);
}
