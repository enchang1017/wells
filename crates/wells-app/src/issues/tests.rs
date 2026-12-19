use std::path::{Path, PathBuf};

use wells_core::AgentRegistry;
use wells_core::jira::{Issue, StatusCategory};
use wells_protocol::AgentKind;
use wells_test_harness::{TestSandbox, write_script};

use super::*;
use crate::review::ReviewOptions;

fn issue() -> Issue {
    Issue {
        key: "AB-1".into(),
        summary: "Fix login crash".into(),
        status: "To Do".into(),
        category: StatusCategory::ToDo,
        assignee: None,
        issue_type: None,
        description: "Steps:\n1. open".into(),
        description_clipped: false,
        site: None,
    }
}

fn options(sandbox: &TestSandbox, bin: &Path) -> ReviewOptions {
    ReviewOptions {
        search_path: bin.display().to_string(),
        env: sandbox.isolated_git_env().expect("git env"),
        ..ReviewOptions::default()
    }
}

fn git(sandbox: &TestSandbox, dir: &Path, args: &[&str]) -> String {
    let out = sandbox
        .git_command(dir)
        .expect("git")
        .args(args)
        .output()
        .expect("git");
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn repo(sandbox: &TestSandbox) -> PathBuf {
    let repo = sandbox.root_dir().join("repo");
    std::fs::create_dir_all(&repo).expect("repo");
    git(sandbox, &repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "a\n").expect("a");
    git(sandbox, &repo, &["add", "-A"]);
    git(sandbox, &repo, &["commit", "-q", "-m", "seed"]);
    repo
}

#[test]
fn default_agent_gets_the_issue_as_its_last_argument() {
    let dir = std::env::temp_dir().join("wells-issue-plan-none");
    let url = "https://acme.atlassian.net/browse/AB-1";
    let plan = plan_issue_start(
        &issue(),
        Some(url),
        &dir,
        None,
        AgentKind::Claude,
        &AgentRegistry::builtin(),
    )
    .expect("plan");
    assert_eq!(plan.agent_kind, AgentKind::Claude);
    assert_eq!(plan.command.len(), 2, "{:?}", plan.command);
    assert_eq!(plan.command.last(), Some(&plan.first_message));
    assert!(
        plan.first_message
            .starts_with("Work on Jira issue AB-1: Fix login crash\nIssue: https://")
    );
    assert!(plan.first_message.ends_with("Steps:\n1. open"));
    assert_eq!(plan.template, None);
    let shell = plan_issue_start(
        &issue(),
        None,
        &dir,
        None,
        AgentKind::Shell,
        &AgentRegistry::builtin(),
    )
    .expect("shell");
    assert_eq!(
        shell.command.len(),
        1,
        "a shell never receives the text as a script path"
    );
}

#[test]
fn project_issue_template_wraps_the_issue_and_forces_arg_mode() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let project = sandbox.root_dir().join("proj");
    let templates = project.join(".wells").join("templates");
    std::fs::create_dir_all(&templates).expect("templates");
    std::fs::write(
        templates.join("issue.md"),
        "---\ncommand: [\"/bin/echo\", \"--flag\"]\nfirst_message_mode: stdin\n---\nFollow CONTRIBUTING.md.\n",
    )
    .expect("template");
    let plan = plan_issue_start(
        &issue(),
        None,
        &project,
        None,
        AgentKind::Claude,
        &AgentRegistry::builtin(),
    )
    .expect("plan");
    assert_eq!(&plan.command[..2], ["/bin/echo", "--flag"]);
    assert!(
        plan.first_message
            .starts_with("Follow CONTRIBUTING.md.\n\nWork on Jira issue AB-1")
    );
    assert_eq!(plan.command[2], plan.first_message);
    assert_eq!(plan.template, Some(templates.join("issue.md")));
    std::fs::write(
        templates.join("issue.md"),
        "---\nfirst_message_mode: carrier-pigeon\n---\n",
    )
    .expect("bad");
    let err = plan_issue_start(
        &issue(),
        None,
        &project,
        None,
        AgentKind::Claude,
        &AgentRegistry::builtin(),
    )
    .expect_err("invalid");
    assert!(err.contains("`issue` template is invalid"), "{err}");
}

#[test]
fn issue_links_need_a_key_and_a_safe_site() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let bin = sandbox.root_dir().join("bin");
    write_script(&bin, "open", "exit 0").expect("open");
    let options = options(&sandbox, &bin);
    let plan = plan_open_issue(&options, "https://acme.atlassian.net/", "AB-1").expect("https");
    assert_eq!(plan.args, ["https://acme.atlassian.net/browse/AB-1"]);
    let local = plan_open_issue(&options, "http://127.0.0.1:9", "AB-1").expect("loopback");
    assert_eq!(local.args, ["http://127.0.0.1:9/browse/AB-1"]);
    assert!(plan_open_issue(&options, "http://jira.acme.io", "AB-1").is_err());
    assert!(plan_open_issue(&options, "https://acme.atlassian.net", "AB-1/../x").is_err());
}

#[test]
fn worktrees_are_created_once_then_reused_and_excluded() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let bin = sandbox.root_dir().join("bin");
    std::fs::create_dir_all(&bin).expect("bin");
    let options = options(&sandbox, &bin);
    let repo = repo(&sandbox);
    let first = ensure_issue_worktree(&repo, "AB-1-fix-login", &options).expect("create");
    assert!(first.created);
    assert_eq!(
        std::fs::canonicalize(&first.path).ok(),
        std::fs::canonicalize(repo.join(".worktrees").join("AB-1-fix-login")).ok()
    );
    assert_eq!(
        git(
            &sandbox,
            &first.path,
            &["rev-parse", "--abbrev-ref", "HEAD"]
        ),
        "AB-1-fix-login"
    );
    assert_eq!(
        git(&sandbox, &repo, &["status", "--porcelain"]),
        "",
        "worktrees are excluded"
    );
    let again = ensure_issue_worktree(&first.path, "AB-1-fix-login", &options).expect("reuse");
    assert!(!again.created);
    assert_eq!(
        std::fs::canonicalize(&again.path).ok(),
        std::fs::canonicalize(&first.path).ok()
    );
    let exclude = std::fs::read_to_string(repo.join(".git/info/exclude")).expect("exclude");
    assert_eq!(exclude.matches("/.worktrees/").count(), 1);

    git(&sandbox, &repo, &["branch", "AB-2-old"]);
    let existing = ensure_issue_worktree(&repo, "AB-2-old", &options).expect("existing branch");
    assert!(existing.created);
    assert!(ensure_issue_worktree(&repo, "bad..name", &options).is_err());
    let plain = sandbox.root_dir().join("plain");
    std::fs::create_dir_all(&plain).expect("plain");
    assert!(
        ensure_issue_worktree(&plain, "AB-3", &options)
            .expect_err("plain")
            .contains("not a git repository")
    );
    let empty = sandbox.root_dir().join("empty");
    std::fs::create_dir_all(&empty).expect("empty");
    git(&sandbox, &empty, &["init", "-q", "-b", "main"]);
    assert!(
        ensure_issue_worktree(&empty, "AB-4", &options)
            .expect_err("unborn")
            .contains("no commits")
    );
}
