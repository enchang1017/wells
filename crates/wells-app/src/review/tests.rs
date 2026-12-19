use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use wells_test_harness::{TestSandbox, write_script};

use super::*;
use crate::panels::GitFile;

fn options_with(bin: &Path, git: Option<PathBuf>) -> ReviewOptions {
    ReviewOptions {
        git: git.unwrap_or_else(|| PathBuf::from("git")),
        search_path: bin.display().to_string(),
        env: Vec::new(),
        git_timeout: Duration::from_secs(2),
        forge_timeout: Duration::from_secs(2),
        ..ReviewOptions::default()
    }
}

fn file(code: &str, path: &str, orig: Option<&str>) -> GitFile {
    GitFile {
        code: code.to_owned(),
        path: path.to_owned(),
        orig_path: orig.map(str::to_owned),
    }
}

#[test]
fn porcelain_v2_headers_give_branch_upstream_and_ahead_behind() {
    let raw = "# branch.oid abc\n# branch.head main\n# branch.upstream origin/main\n# branch.ab +2 -1\n1 .M N... 100644 100644 100644 a b src/x.rs\n";
    let status = parse_porcelain_v2(raw);
    assert_eq!(status.head.as_deref(), Some("main"));
    assert_eq!(status.upstream_remote(), Some("origin"));
    assert_eq!((status.ahead, status.behind), (2, 1));
    assert!(status.has_commits && status.dirty);
    assert_eq!(status.label(), "main ↑2 ↓1");
    assert_eq!(status.tracking(), "2 ahead, 1 behind origin/main");

    let synced = parse_porcelain_v2(
        "# branch.oid a\n# branch.head dev\n# branch.upstream up/dev\n# branch.ab +0 -0\n",
    );
    assert_eq!(synced.label(), "dev");
    assert_eq!(synced.tracking(), "up to date with up/dev");
    assert!(!synced.dirty);

    let only_behind = parse_porcelain_v2("# branch.head dev\n# branch.ab +0 -4\n");
    assert_eq!(only_behind.label(), "dev ↓4");

    let local = parse_porcelain_v2("# branch.oid (initial)\n# branch.head feature/x\n");
    assert!(!local.has_commits);
    assert_eq!(local.tracking(), "no upstream (not pushed)");
    assert_eq!(local.upstream_remote(), None);

    let detached = parse_porcelain_v2("# branch.oid abc\n# branch.head (detached)\n");
    assert_eq!(detached.head, None);
    assert_eq!(detached.label(), "detached");
    assert_eq!(detached.tracking(), "detached HEAD");

    let odd = parse_porcelain_v2("# branch.ab garbage\n# nothing\n#\n");
    assert_eq!((odd.ahead, odd.behind), (0, 0));
}

#[test]
fn worktree_list_parses_branches_detached_bare_and_flags() {
    let raw = "worktree /repo\nHEAD abc\nbranch refs/heads/main\n\nworktree /repo/.worktrees/f1\nHEAD def\nbranch refs/heads/feat/f1\nlocked\n\nworktree /tmp/old\nHEAD 123\ndetached\nprunable gitdir file points to non-existent location\n\nworktree /bare.git\nbare\n";
    let list = parse_worktree_list(raw);
    assert_eq!(list.len(), 4);
    assert_eq!(list[0].branch_label(), "main");
    assert_eq!(list[1].branch.as_deref(), Some("feat/f1"));
    assert!(list[1].locked);
    assert!(list[2].detached && list[2].prunable);
    assert_eq!(list[2].branch_label(), "(detached)");
    assert_eq!(list[3].branch_label(), "(bare)");
    assert!(parse_worktree_list("HEAD orphan\n").is_empty());

    let many: String = (0..WORKTREE_MAX + 10)
        .map(|i| format!("worktree /w{i}\nbranch refs/heads/b{i}\n\n"))
        .collect();
    assert_eq!(parse_worktree_list(&many).len(), WORKTREE_MAX);
}

#[test]
fn unified_diff_lines_are_classified_counted_clipped_and_capped() {
    let raw = "diff --git a/q.sql b/q.sql\nindex 1..2 100644\n--- a/q.sql\n+++ b/q.sql\n@@ -1,3 +1,3 @@\n select 1;\n--- old comment\n+-- new comment\n\\ No newline at end of file\n\tindented\n";
    let diff = parse_unified_diff(raw.as_bytes(), "q.sql", 100, 400, true);
    let kinds: Vec<DiffLineKind> = diff.lines.iter().map(|l| l.kind).collect();
    assert_eq!(
        kinds,
        vec![
            DiffLineKind::Meta,
            DiffLineKind::Meta,
            DiffLineKind::Meta,
            DiffLineKind::Meta,
            DiffLineKind::Hunk,
            DiffLineKind::Context,
            DiffLineKind::Removed,
            DiffLineKind::Added,
            DiffLineKind::Meta,
            DiffLineKind::Context,
        ]
    );
    assert_eq!((diff.added, diff.removed), (1, 1));
    assert_eq!(diff.lines[9].text, "    indented");
    assert!(!diff.binary && diff.complete && diff.hidden() == 0);

    let binary = parse_unified_diff(
        b"diff --git a/i.png b/i.png\nBinary files a/i.png and b/i.png differ\n",
        "i.png",
        10,
        10,
        true,
    );
    assert!(binary.binary);

    let long: String = std::iter::once("@@ -1 +1 @@\n".to_owned())
        .chain((0..50).map(|i| format!("+{}\n", "x".repeat(i * 3))))
        .collect();
    let capped = parse_unified_diff(long.as_bytes(), "big", 10, 20, false);
    assert_eq!(capped.lines.len(), 10);
    assert_eq!(capped.total_lines, 51);
    assert_eq!(capped.hidden(), 41);
    assert_eq!(capped.added, 50, "counts cover hidden lines too");
    assert!(!capped.complete);
    assert!(capped.lines.iter().all(|l| l.text.chars().count() <= 21));
}

#[test]
fn diff_args_compare_with_head_or_with_nothing_for_new_files() {
    let tracked = diff_args(&file(" M", "src/a.rs", None), true);
    assert_eq!(
        tracked,
        [
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--find-renames",
            "HEAD",
            "--",
            "src/a.rs"
        ]
    );
    let renamed = diff_args(&file("R ", "new.rs", Some("old.rs")), true);
    assert_eq!(renamed[renamed.len() - 2..], ["old.rs", "new.rs"]);
    let untracked = diff_args(&file("??", "n.txt", None), true);
    assert_eq!(untracked[3..], ["--no-index", "--", "/dev/null", "n.txt"]);
    let unborn = diff_args(&file("A ", "first.txt", None), false);
    assert!(unborn.contains(&"--no-index".to_owned()));
    assert!(!unborn.contains(&"HEAD".to_owned()));
}

#[test]
fn remote_hosts_choose_github_gitlab_or_unsupported() {
    let cases = [
        ("git@github.com:o/r.git", Some("github.com")),
        ("https://github.com/o/r", Some("github.com")),
        (
            "ssh://git@gitlab.example.com:2222/g/r.git",
            Some("gitlab.example.com"),
        ),
        ("https://user:pw@GitLab.com/g/r", Some("gitlab.com")),
        ("git@bitbucket.org:o/r.git", Some("bitbucket.org")),
        ("/srv/git/r.git", None),
        ("file:///srv/git/r.git", None),
        ("", None),
    ];
    for (url, host) in cases {
        assert_eq!(remote_host(url).as_deref(), host, "{url}");
    }
    assert_eq!(classify_host("github.com"), Some(ForgeKind::GitHub));
    assert_eq!(classify_host("api.github.com"), Some(ForgeKind::GitHub));
    assert_eq!(classify_host("gitlab.example.com"), Some(ForgeKind::GitLab));
    assert_eq!(
        classify_host("code.gitlab.internal"),
        Some(ForgeKind::GitLab)
    );
    assert_eq!(classify_host("bitbucket.org"), None);
    assert_eq!(classify_host("notgithub.com"), None);
}

#[test]
fn gh_json_maps_state_draft_and_check_rollup() {
    let raw = r#"{"number":12,"title":"Add review","state":"OPEN","isDraft":false,"url":"https://github.com/o/r/pull/12",
        "statusCheckRollup":[
          {"__typename":"CheckRun","status":"COMPLETED","conclusion":"SUCCESS"},
          {"__typename":"CheckRun","status":"COMPLETED","conclusion":"SKIPPED"},
          {"__typename":"CheckRun","status":"IN_PROGRESS","conclusion":""},
          {"__typename":"StatusContext","state":"SUCCESS"}]}"#;
    let pr = parse_gh_pr(raw).expect("pr");
    assert_eq!(pr.reference(), "PR #12");
    assert_eq!(pr.state, PrState::Open);
    assert_eq!(pr.checks.passed, 2);
    assert_eq!(pr.checks.pending, 1);
    assert_eq!(pr.checks.skipped, 1);
    assert_eq!(pr.checks.state(), CiState::Pending);
    assert_eq!(pr.summary(), "PR #12 open · CI running (1 pending)");

    let failing = r#"{"number":3,"state":"OPEN","isDraft":true,"url":"u","statusCheckRollup":[
        {"status":"COMPLETED","conclusion":"FAILURE"},{"state":"SUCCESS"},{"state":"EXPECTED"}]}"#;
    let pr = parse_gh_pr(failing).expect("draft");
    assert_eq!(pr.state, PrState::Draft);
    assert_eq!(pr.checks.state(), CiState::Failing);
    assert_eq!(pr.checks.label(), "CI failing (1 of 3)");

    let merged = parse_gh_pr(r#"{"number":4,"state":"MERGED","isDraft":true}"#).expect("m");
    assert_eq!(merged.state, PrState::Merged);
    assert_eq!(merged.checks.label(), "no CI checks");
    let closed = parse_gh_pr(r#"{"number":5,"state":"CLOSED"}"#).expect("c");
    assert_eq!(closed.state, PrState::Closed);

    assert!(parse_gh_pr("not json").is_err());
    assert!(
        parse_gh_pr(r#"{"title":"x"}"#)
            .expect_err("no number")
            .contains("number")
    );
}

#[test]
fn glab_json_maps_state_draft_and_pipeline() {
    let raw = r#"{"iid":7,"title":"Fix","state":"opened","draft":false,"web_url":"https://gitlab.com/g/r/-/merge_requests/7","head_pipeline":{"status":"running"}}"#;
    let mr = parse_glab_mr(raw).expect("mr");
    assert_eq!(mr.reference(), "MR !7");
    assert_eq!(mr.state, PrState::Open);
    assert_eq!(mr.checks.state(), CiState::Pending);

    let wip =
        r#"{"iid":8,"state":"opened","work_in_progress":true,"pipeline":{"status":"success"}}"#;
    let mr = parse_glab_mr(wip).expect("wip");
    assert_eq!(mr.state, PrState::Draft);
    assert_eq!(mr.checks.label(), "CI passing (1/1)");

    let failed = r#"{"iid":9,"state":"merged","head_pipeline":{"status":"failed"},"pipeline":{"status":"success"}}"#;
    let mr = parse_glab_mr(failed).expect("merged");
    assert_eq!(mr.state, PrState::Merged);
    assert_eq!(mr.checks.state(), CiState::Failing);

    let none = parse_glab_mr(r#"{"iid":1,"state":"locked","head_pipeline":null}"#).expect("n");
    assert_eq!(none.state, PrState::Closed);
    assert_eq!(none.checks.state(), CiState::None);
    assert!(parse_glab_mr(r#"{"id":1}"#).is_err());
}

#[test]
fn cli_errors_become_login_permission_or_missing_pr_states() {
    let gh = ForgeKind::GitHub;
    let no_pr = classify_cli_error(gh, "feat", "no pull requests found for branch \"feat\"");
    assert_eq!(no_pr, ForgeState::NoPullRequest(gh, "feat".to_owned()));
    assert_eq!(no_pr.summary(), "No PR for feat");

    let login = classify_cli_error(
        gh,
        "feat",
        "To get started with GitHub CLI, please run:  gh auth login",
    );
    assert!(matches!(login, ForgeState::NotAuthenticated(..)));
    assert!(
        login.summary().contains("gh auth login"),
        "{}",
        login.summary()
    );
    let token = classify_cli_error(ForgeKind::GitLab, "b", "\nERROR: 401 Unauthorized\n");
    assert!(matches!(token, ForgeState::NotAuthenticated(_, ref d) if d.contains("401")));
    assert!(token.summary().contains("glab auth login"));

    let denied = classify_cli_error(
        gh,
        "b",
        "GraphQL: Could not resolve to a Repository with the name 'o/r'.",
    );
    assert!(matches!(denied, ForgeState::NoPermission(..)), "{denied:?}");
    let forbidden = classify_cli_error(ForgeKind::GitLab, "b", "403 Forbidden");
    assert!(forbidden.summary().contains("no access"));

    let mr = classify_cli_error(
        ForgeKind::GitLab,
        "b",
        "no open merge request available for \"b\"",
    );
    assert_eq!(mr.summary(), "No MR for b");
    let other = classify_cli_error(gh, "b", "boom\nmore");
    assert_eq!(other, ForgeState::Failed(gh, "boom".to_owned()));
    let silent = classify_cli_error(gh, "b", "  ");
    assert!(matches!(silent, ForgeState::Failed(_, ref m) if m.contains("without output")));
}

#[test]
fn forge_state_summaries_explain_every_grey_state() {
    let summaries = [
        ForgeState::NoRemote.summary(),
        ForgeState::Unsupported("bitbucket.org".into()).summary(),
        ForgeState::NoBranch.summary(),
        ForgeState::CliMissing(ForgeKind::GitLab).summary(),
        ForgeState::TimedOut(ForgeKind::GitHub).summary(),
        ForgeState::Failed(ForgeKind::GitHub, "x".into()).summary(),
    ];
    assert!(summaries[0].contains("No git remote"));
    assert!(summaries[1].contains("Unsupported remote bitbucket.org"));
    assert!(summaries[2].contains("Detached"));
    assert!(summaries[3].contains("`glab`") && summaries[3].contains("stores no tokens"));
    assert!(summaries[4].contains("did not answer"));
    assert!(summaries[5].contains("`gh` failed: x"));
    assert!(ForgeState::NoRemote.pull_request().is_none());
}

fn fake_repo_git(bin: &Path, url: &str) -> PathBuf {
    write_script(
        bin,
        "fake-git",
        &format!("case \"$*\" in *'remote get-url origin'*) echo '{url}';; *) exit 2;; esac"),
    )
    .expect("fake git")
}

fn branch(head: Option<&str>) -> BranchStatus {
    BranchStatus {
        head: head.map(str::to_owned),
        ..BranchStatus::default()
    }
}

#[test]
fn forge_loader_handles_missing_cli_login_unsupported_and_detached() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let root = sandbox.root_dir();
    let bin = root.join("fake-bin");
    let git = fake_repo_git(&bin, "git@github.com:o/r.git");
    let options = options_with(&bin, Some(git));
    let feat = branch(Some("feat"));
    assert_eq!(
        load_forge_state(root, &feat, &options),
        ForgeState::CliMissing(ForgeKind::GitHub)
    );
    assert_eq!(
        load_forge_state(root, &branch(None), &options),
        ForgeState::NoBranch
    );

    write_script(
        &bin,
        "gh",
        "echo 'run gh auth login to authenticate' >&2; exit 4",
    )
    .expect("gh");
    let state = load_forge_state(root, &feat, &options);
    assert!(
        matches!(state, ForgeState::NotAuthenticated(..)),
        "{state:?}"
    );

    write_script(&bin, "gh", "echo \"$PWD|$*\" > \"${0%/*}/gh.args\"; echo '{\"number\":2,\"state\":\"OPEN\",\"url\":\"https://github.com/o/r/pull/2\"}'").expect("gh");
    let state = load_forge_state(root, &feat, &options);
    assert_eq!(state.pull_request().map(|pr| pr.number), Some(2));
    let args = std::fs::read_to_string(bin.join("gh.args")).expect("args");
    assert!(args.contains("pr view --json"), "{args}");
    assert!(!args.contains("push") && !args.contains("create"), "{args}");

    let other = fake_repo_git(&bin, "git@bitbucket.org:o/r.git");
    let options = options_with(&bin, Some(other));
    assert_eq!(
        load_forge_state(root, &feat, &options),
        ForgeState::Unsupported("bitbucket.org".to_owned())
    );
    let none = write_script(&bin, "no-remote-git", "exit 2").expect("git");
    let options = options_with(&bin, Some(none));
    assert_eq!(
        load_forge_state(root, &feat, &options),
        ForgeState::NoRemote
    );
}

#[test]
fn forge_loader_gives_up_on_a_slow_cli() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let root = sandbox.root_dir();
    let bin = root.join("fake-bin");
    let git = fake_repo_git(&bin, "https://github.com/o/r");
    let options = options_with(&bin, Some(git));
    let feat = branch(Some("feat"));
    write_script(&bin, "gh", "exec /bin/sleep 5").expect("slow gh");
    let started = Instant::now();
    let slow = ReviewOptions {
        forge_timeout: Duration::from_millis(200),
        ..options.clone()
    };
    assert_eq!(
        load_forge_state(root, &feat, &slow),
        ForgeState::TimedOut(ForgeKind::GitHub)
    );
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[test]
fn editor_plans_prefer_code_cursor_zed_then_finder() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let root = sandbox.root_dir();
    let bin = root.join("eb");
    let target = root.join("project");
    std::fs::create_dir_all(&target).expect("project");
    let file = target.join("a.rs");
    std::fs::write(&file, "fn main() {}\n").expect("file");
    let options = options_with(&bin, None);

    let err = plan_open_in_editor(&options, &target).expect_err("nothing installed");
    assert!(err.contains("no editor found"), "{err}");
    let err = plan_open_in_editor(&options, &root.join("gone")).expect_err("missing");
    assert!(err.contains("does not exist"), "{err}");

    write_script(&bin, "open", "exit 0").expect("open");
    let finder = plan_open_in_editor(&options, &target).expect("finder");
    assert_eq!(finder.label, "Finder");
    assert_eq!(finder.args, vec![target.display().to_string()]);
    let reveal = plan_open_in_editor(&options, &file).expect("reveal");
    assert_eq!(reveal.args[0], "-R");

    for (cli, label) in [("zed", "Zed"), ("cursor", "Cursor"), ("code", "VS Code")] {
        write_script(&bin, cli, "exit 0").expect(cli);
        let plan = plan_open_in_editor(&options, &target).expect(cli);
        assert_eq!(plan.label, label);
        assert_eq!(plan.program, bin.join(cli));
    }
}

#[test]
fn urls_must_be_https_without_whitespace() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let bin = sandbox.root_dir().join("ub");
    let options = options_with(&bin, None);
    let err = plan_open_url(&options, "https://github.com/o/r/pull/1").expect_err("no open");
    assert!(err.contains("`open`"), "{err}");
    write_script(&bin, "open", "exit 0").expect("open");
    assert!(plan_open_url(&options, " https://github.com/o/r/pull/1 ").is_ok());
    for bad in [
        "http://x",
        "file:///etc/passwd",
        "https://",
        "https://a b",
        "javascript:x",
        "https://a\nb",
    ] {
        assert!(plan_open_url(&options, bad).is_err(), "{bad:?}");
    }
}

#[test]
fn bounded_runner_reports_missing_programs_timeouts_and_caps_output() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let bin = sandbox.root_dir().join("rb");
    let missing = std::process::Command::new(bin.join("absent"));
    assert_eq!(
        run_bounded(missing, Duration::from_secs(1), 10),
        Err(RunError::NotFound)
    );
    let slow = write_script(&bin, "slow", "exec sleep 5").expect("slow");
    let started = Instant::now();
    let result = run_bounded(
        std::process::Command::new(slow),
        Duration::from_millis(100),
        10,
    );
    assert!(matches!(result, Err(RunError::TimedOut(_))), "{result:?}");
    assert!(started.elapsed() < Duration::from_secs(3));
    let chatty = write_script(
        &bin,
        "chatty",
        "i=0; while [ $i -lt 2000 ]; do echo line$i; i=$((i+1)); done; echo oops >&2; exit 3",
    )
    .expect("chatty");
    let out = run_bounded(
        std::process::Command::new(chatty),
        Duration::from_secs(5),
        64,
    )
    .expect("ran");
    assert_eq!(out.stdout.len(), 64);
    assert!(out.overflow);
    assert_eq!(out.first_error_line(), "oops");
    assert_eq!(out.status.code(), Some(3));
}
