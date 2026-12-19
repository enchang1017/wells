use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use gpui::{Entity, TestAppContext, VisualTestContext};

use super::super::WellsAppView;
use super::test_support::{
    Fixture, bounds, click, drag, draw, menu_entry, pending, report, right_click, row_of, run,
    settle, use_folder,
};
use super::{Detail, LogData, Pending, Snapshot};
use crate::review::{GitOp, HistoryOp, LogCommit, WorkingStatus, layout_graph};

fn branched_repo(fixture: &Fixture, name: &str) -> PathBuf {
    let repo = fixture.repo(name);
    let commit = |file: &str, message: &str| {
        std::fs::write(repo.join(file), format!("{message}\n")).expect("write");
        fixture.git(&repo, &["add", "-A"]);
        fixture.git(&repo, &["commit", "-q", "-m", message]);
    };
    commit("b.txt", "second");
    fixture.git(&repo, &["switch", "-q", "-c", "side"]);
    commit("side.txt", "side work");
    fixture.git(&repo, &["switch", "-q", "main"]);
    commit("c.txt", "third");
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

fn selected_sha(view: &Entity<WellsAppView>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |v, _| {
        v.panels
            .workbench
            .detail
            .as_ref()
            .and_then(Detail::commit_sha)
            .map(str::to_owned)
    })
}

fn key(cx: &mut VisualTestContext, keys: &str) {
    cx.simulate_keystrokes(keys);
    settle(cx);
}

#[gpui::test]
fn keyboard_moves_the_selection_opens_diffs_and_escape_backs_out(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let repo = branched_repo(&fixture, "keys");
    std::fs::write(repo.join("a.txt"), "dirty\n").expect("dirty");
    let (view, cx) = open_on(&fixture, cx, &repo);
    assert!(view.read_with(cx, |v, _| matches!(
        v.panels.workbench.detail,
        Some(Detail::Wip)
    )));
    key(cx, "down");
    let head = fixture.git(&repo, &["rev-parse", "HEAD"]);
    assert_eq!(selected_sha(&view, cx), Some(head));
    assert!(
        bounds("git-detail-subject").is_some(),
        "details load for the selection"
    );
    key(cx, "enter");
    assert!(
        bounds("git-diff-back").is_some(),
        "Enter opens the first file's diff"
    );
    key(cx, "escape");
    assert!(bounds("git-graph").is_some() && bounds("git-diff-back").is_none());
    key(cx, "up");
    assert!(view.read_with(cx, |v, _| matches!(
        v.panels.workbench.detail,
        Some(Detail::Wip)
    )));
    key(cx, "escape");
    assert!(view.read_with(cx, |v, _| v.panels.workbench.detail.is_none()));
    key(cx, "cmd-f");
    cx.simulate_input("side");
    settle(cx);
    let found = view.read_with(cx, |v, _| {
        v.panels.workbench.search.as_ref().map(|s| s.matches.len())
    });
    assert_eq!(found, Some(1));
    key(cx, "enter");
    let side = fixture.git(&repo, &["rev-parse", "side"]);
    assert_eq!(selected_sha(&view, cx), Some(side));
    key(cx, "escape");
    assert!(view.read_with(cx, |v, _| v.panels.workbench.search.is_none()));
    key(cx, "/");
    assert!(view.read_with(cx, |v, _| v.panels.workbench.search.is_some()));
}

fn tag_and_cherry_pick(
    fixture: &Fixture,
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    repo: &Path,
) {
    let second = row_of(view, cx, "second");
    right_click(cx, &format!("git-row-{second}"));
    assert!(bounds("git-menu").is_some());
    let entry = menu_entry(view, cx, "Create tag here…");
    click(cx, &entry);
    cx.simulate_input("v9");
    key(cx, "enter");
    assert_eq!(
        fixture.git(repo, &["rev-parse", "v9^{commit}"]),
        fixture.git(repo, &["rev-parse", "HEAD~1"])
    );
    assert!(
        bounds("git-side-tag-0").is_some(),
        "the sidebar lists the tag"
    );
    let side = row_of(view, cx, "side work");
    right_click(cx, &format!("git-row-{side}"));
    let entry = menu_entry(view, cx, "Cherry-pick");
    click(cx, &entry);
    assert!(report(view, cx).ok);
    assert_eq!(
        fixture.git(repo, &["log", "-1", "--format=%s"]),
        "side work"
    );
}

fn hard_reset_needs_two_clicks(
    fixture: &Fixture,
    view: &Entity<WellsAppView>,
    cx: &mut VisualTestContext,
    repo: &Path,
) {
    let seed = row_of(view, cx, "seed");
    right_click(cx, &format!("git-row-{seed}"));
    let entry = menu_entry(view, cx, "Reset current branch here (hard)…");
    click(cx, &entry);
    assert!(matches!(
        pending(view, cx),
        Some(Pending::Op { armed: false, .. })
    ));
    let before = fixture.git(repo, &["rev-parse", "HEAD"]);
    click(cx, "git-confirm");
    assert!(matches!(
        pending(view, cx),
        Some(Pending::Op { armed: true, .. })
    ));
    assert_eq!(
        fixture.git(repo, &["rev-parse", "HEAD"]),
        before,
        "nothing ran yet"
    );
    click(cx, "git-confirm");
    assert_eq!(fixture.git(repo, &["log", "--format=%s", "-1"]), "seed");
}

#[gpui::test]
fn context_menus_tag_cherry_pick_and_hard_reset_needs_two_confirms(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let repo = branched_repo(&fixture, "menus");
    let (view, cx) = open_on(&fixture, cx, &repo);
    tag_and_cherry_pick(&fixture, &view, cx, &repo);
    hard_reset_needs_two_clicks(&fixture, &view, cx, &repo);
}

#[gpui::test]
fn the_wip_row_commits_and_undo_soft_resets_after_a_confirm(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let repo = fixture.repo("wip");
    std::fs::write(repo.join("notes.txt"), "n\n").expect("notes");
    let (view, cx) = open_on(&fixture, cx, &repo);
    assert!(bounds("git-row-0").is_some());
    click(cx, "git-stage-all");
    click(cx, "git-summary");
    cx.simulate_input("Add notes");
    click(cx, "git-description");
    cx.simulate_input("Why they matter");
    click(cx, "git-commit");
    assert_eq!(
        fixture.git(&repo, &["log", "-1", "--format=%B"]),
        "Add notes\n\nWhy they matter"
    );
    let head = fixture.git(&repo, &["rev-parse", "HEAD"]);
    assert_eq!(
        selected_sha(&view, cx),
        Some(head),
        "a clean tree selects HEAD"
    );
    click(cx, "git-undo");
    assert!(matches!(
        pending(&view, cx),
        Some(Pending::Op {
            op: GitOp::History(HistoryOp::UndoCommit),
            ..
        })
    ));
    click(cx, "git-confirm");
    assert_eq!(fixture.git(&repo, &["log", "-1", "--format=%s"]), "seed");
    assert_eq!(
        fixture.git(&repo, &["diff", "--cached", "--name-only"]),
        "notes.txt"
    );
    fixture.git(&repo, &["commit", "-q", "-m", "Add notes again"]);
    let remote = fixture.sandbox.root_dir().join("wip-origin.git");
    std::fs::create_dir_all(&remote).expect("remote");
    fixture.git(&remote, &["init", "-q", "--bare", "-b", "main"]);
    fixture.git(
        &repo,
        &["remote", "add", "origin", &remote.display().to_string()],
    );
    fixture.git(&repo, &["push", "-q", "-u", "origin", "main"]);
    view.update(cx, |v, cx| v.reload_git_workbench(cx));
    settle(cx);
    let err = run(&view, cx, "git.undo_commit", &[]).expect_err("pushed");
    assert!(err.message.contains("already pushed"), "{}", err.message);
}

#[gpui::test]
fn splitters_and_column_handles_resize_the_layout(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let repo = branched_repo(&fixture, "split");
    let (view, cx) = open_on(&fixture, cx, &repo);
    let widths = |view: &Entity<WellsAppView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |v, _| v.panels.workbench.widths)
    };
    let start = widths(&view, cx);
    drag(cx, "git-split-sidebar", 60.0);
    drag(cx, "git-split-detail", -40.0);
    drag(cx, "git-col-author", -30.0);
    drag(cx, "git-col-graph", 50.0);
    let end = widths(&view, cx);
    assert!((end.sidebar - start.sidebar - 60.0).abs() < 1.0, "{end:?}");
    assert!((end.detail - start.detail - 40.0).abs() < 1.0, "{end:?}");
    assert!((end.author - start.author - 30.0).abs() < 1.0, "{end:?}");
    assert!(end.graph >= 64.0 + 49.0, "{end:?}");
    drag(cx, "git-split-sidebar", -200.0);
    assert!((widths(&view, cx).sidebar - 150.0).abs() < 1.0, "clamped");
    assert!(view.read_with(cx, |v, _| v.panels.workbench.drag.is_none()));
}

fn synthetic_log(count: usize) -> LogData {
    let commits: Vec<LogCommit> = (0..count)
        .map(|i| {
            let mut parents = Vec::new();
            if i + 1 < count {
                parents.push(format!("{:040x}", i + 1));
            }
            if i % 40 == 0 && i + 9 < count {
                parents.push(format!("{:040x}", i + 9));
            }
            LogCommit {
                sha: format!("{i:040x}"),
                parents,
                author: format!("Author {}", i % 7),
                time: 1_700_000_000 - i64::try_from(i).unwrap_or(0) * 600,
                refs: String::new(),
                subject: format!("Synthetic change number {i}"),
            }
        })
        .collect();
    let graph = layout_graph(
        commits
            .iter()
            .map(|c| (c.sha.as_str(), c.parents.as_slice())),
        false,
    );
    LogData {
        pills: vec![Vec::new(); commits.len()],
        commits,
        more: true,
        graph,
        wip: false,
        fingerprint: "synthetic".to_owned(),
    }
}

fn install(view: &Entity<WellsAppView>, cx: &mut VisualTestContext, dir: &Path, log: LogData) {
    view.update(cx, |v, _| {
        let bench = &mut v.panels.workbench;
        bench.dir = Some(dir.display().to_string());
        bench.loaded_at = Some(Instant::now());
        bench.loading = false;
        bench.detail = None;
        bench.snapshot = Some(Ok(Snapshot {
            root: dir.display().to_string(),
            status: WorkingStatus::default(),
            branches: Vec::new(),
            tags: Vec::new(),
            stashes: Vec::new(),
            worktrees: Vec::new(),
            remotes: Vec::new(),
            log: Arc::new(log),
            in_progress: None,
            head: None,
            head_pushed: false,
            head_has_parent: true,
        }));
    });
}

#[gpui::test]
fn ten_thousand_commits_render_through_the_virtualized_list_quickly(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let dir = fixture.sandbox.root_dir().join("synthetic");
    std::fs::create_dir_all(&dir).expect("dir");
    let (view, cx) = open_on(&fixture, cx, &dir);
    install(&view, cx, &dir, synthetic_log(10_000));
    let started = Instant::now();
    draw(cx);
    draw(cx);
    let first = started.elapsed();
    assert!(
        bounds("git-row-0").is_some() && bounds("git-row-9999").is_none(),
        "only visible rows render"
    );
    view.update(cx, |v, cx| v.select_git_row(9_999, cx));
    let started = Instant::now();
    draw(cx);
    draw(cx);
    let scrolled = started.elapsed();
    assert!(
        bounds("git-row-9999").is_some(),
        "the selection scrolls into view"
    );
    view.update(cx, |v, _| {
        v.panels
            .workbench
            .list_scroll
            .scroll_to_item(10_000, gpui::ScrollStrategy::Top);
    });
    draw(cx);
    draw(cx);
    assert!(
        bounds("git-log-more").is_some(),
        "paging continues after the last row"
    );
    assert!(
        first.as_secs_f32() < 3.0 && scrolled.as_secs_f32() < 3.0,
        "{first:?} {scrolled:?}"
    );
    let lanes = view.read_with(cx, |v, _| v.panels.workbench.log().map(|l| l.graph.width));
    assert_eq!(lanes, Some(2));
}

fn safety_repo(fixture: &Fixture) -> (PathBuf, PathBuf) {
    let repo = branched_repo(fixture, "safety");
    let remote = fixture.sandbox.root_dir().join("safety-origin.git");
    std::fs::create_dir_all(&remote).expect("remote");
    fixture.git(&remote, &["init", "-q", "--bare", "-b", "main"]);
    let url = remote.display().to_string();
    fixture.git(&repo, &["remote", "add", "origin", &url]);
    fixture.git(&repo, &["push", "-q", "origin", "main", "side"]);
    fixture.git(&repo, &["fetch", "-q", "origin"]);
    fixture.git(&repo, &["tag", "v1"]);
    (repo, remote)
}

fn remote_branch_exists(fixture: &Fixture, remote: &Path) -> bool {
    !fixture
        .git(remote, &["branch", "--list", "side"])
        .is_empty()
}

#[gpui::test]
fn remote_and_destructive_desktop_actions_only_open_the_confirm(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let (repo, remote) = safety_repo(&fixture);
    let (view, cx) = open_on(&fixture, cx, &repo);
    let head = fixture.git(&repo, &["rev-parse", "HEAD"]);
    let cases: [(&str, Vec<(&str, &str)>); 5] = [
        ("git.push_tag", vec![("name", "v1")]),
        ("git.delete_remote_branch", vec![("branch", "origin/side")]),
        ("git.reset", vec![("sha", "HEAD~1"), ("mode", "hard")]),
        ("git.checkout_commit", vec![("sha", &head[..10])]),
        ("git.rebase", vec![("onto", "side")]),
    ];
    for (action, params) in cases {
        run(&view, cx, action, &params).expect(action);
        let asked = matches!(pending(&view, cx), Some(Pending::Op { .. }));
        assert!(asked, "{action}");
        click(cx, "git-pending-cancel");
    }
    assert!(fixture.git(&remote, &["tag", "--list"]).is_empty());
    assert!(remote_branch_exists(&fixture, &remote));
    assert_eq!(fixture.git(&repo, &["rev-parse", "HEAD"]), head);
    let side = [("branch", "origin/side")];
    run(&view, cx, "git.delete_remote_branch", &side).expect("asks");
    click(cx, "git-confirm");
    assert!(
        !remote_branch_exists(&fixture, &remote),
        "deleted after Confirm"
    );
    let bad = [("sha", "HEAD"), ("mode", "sideways")];
    assert!(run(&view, cx, "git.reset", &bad).is_err());
    assert!(pending(&view, cx).is_none());
}

fn conflicted_repo(fixture: &Fixture) -> PathBuf {
    let repo = fixture.repo("conflict");
    fixture.git(&repo, &["switch", "-q", "-c", "theirs"]);
    std::fs::write(repo.join("a.txt"), "theirs\n").expect("theirs");
    fixture.git(&repo, &["commit", "-q", "-am", "their change"]);
    fixture.git(&repo, &["switch", "-q", "main"]);
    std::fs::write(repo.join("a.txt"), "ours\n").expect("ours");
    fixture.git(&repo, &["commit", "-q", "-am", "our change"]);
    repo
}

#[gpui::test]
fn a_merge_conflict_shows_the_banner_and_resolves_with_ours_then_continue(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let repo = conflicted_repo(&fixture);
    let (view, cx) = open_on(&fixture, cx, &repo);
    run(&view, cx, "git.merge", &[("branch", "theirs")]).expect("merge starts");
    assert!(!report(&view, cx).ok, "the merge stops with a conflict");
    assert!(bounds("git-conflict-banner").is_some() && bounds("git-seq-continue").is_some());
    assert!(bounds("git-seq-skip").is_none(), "a merge cannot skip");
    click(cx, "git-row-0");
    assert!(bounds("git-conflict-0").is_some());
    click(cx, "git-ours-0");
    assert!(
        matches!(pending(&view, cx), Some(Pending::Op { .. })),
        "use ours asks first"
    );
    click(cx, "git-confirm");
    assert_eq!(
        std::fs::read_to_string(repo.join("a.txt")).expect("a"),
        "ours\n"
    );
    click(cx, "git-seq-continue");
    assert!(report(&view, cx).ok, "{:?}", report(&view, cx));
    assert!(bounds("git-conflict-banner").is_none());
    assert_eq!(
        fixture
            .git(&repo, &["log", "-1", "--format=%P"])
            .split(' ')
            .count(),
        2
    );
}

#[gpui::test]
fn the_sidebar_filters_selects_and_double_click_checks_out(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    let repo = branched_repo(&fixture, "sidebar");
    let (view, cx) = open_on(&fixture, cx, &repo);
    assert!(bounds("git-side-local-1").is_some(), "two local branches");
    click(cx, "git-filter");
    cx.simulate_input("sid");
    key(cx, "escape");
    assert!(
        bounds("git-side-local-1").is_some() && bounds("git-side-local-0").is_none(),
        "only side matches; items keep their index"
    );
    click(cx, "git-side-local-1");
    let side = fixture.git(&repo, &["rev-parse", "side"]);
    assert_eq!(selected_sha(&view, cx), Some(side));
    let target = bounds("git-side-local-1").expect("side");
    cx.simulate_event(gpui::MouseDownEvent {
        position: target.center(),
        button: gpui::MouseButton::Left,
        modifiers: gpui::Modifiers::none(),
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(gpui::MouseUpEvent {
        position: target.center(),
        button: gpui::MouseButton::Left,
        modifiers: gpui::Modifiers::none(),
        click_count: 2,
    });
    settle(cx);
    assert_eq!(fixture.git(&repo, &["branch", "--show-current"]), "side");
    click(cx, "git-sec-local");
    assert!(
        bounds("git-side-local-0").is_none(),
        "the section collapses"
    );
    click(cx, "git-scope-current");
    let rows = view.read_with(cx, |v, _| v.panels.workbench.log().map(LogData::row_count));
    assert_eq!(
        rows,
        Some(3),
        "only side's history: seed, second, side work"
    );
}
