use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

use serde_json::Value;
use wells_core::jira::{JiraConfig, JiraFlavor, Keychain, save_config};
use wells_test_harness::{
    FAKE_JIRA_TOKEN, FakeJira, JiraKnobs, TestSandbox, wait_for_file, write_fake_security,
    write_script,
};

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

const FAKE_AGENT: &str = r#"name=${0##*/}
for last; do :; done
log="${0%/*}/../log"
printf '%s' "$PWD" > "$log/.$name.cwd.$$" && mv "$log/.$name.cwd.$$" "$log/$name.cwd"
printf '%s' "$last" > "$log/.$name.last.$$" && mv "$log/.$name.last.$$" "$log/$name.last"
exec sleep 30"#;

struct Env {
    sandbox: TestSandbox,
    bin: PathBuf,
    log: PathBuf,
    repo: PathBuf,
}

impl Env {
    fn new(agents: &[&str]) -> Self {
        let sandbox = TestSandbox::new().expect("sandbox");
        let root = sandbox.root_dir().to_path_buf();
        let bin = root.join("fake-bin");
        let log = root.join("log");
        fs::create_dir_all(&log).expect("log");
        for agent in agents {
            write_script(&bin, agent, FAKE_AGENT).expect("fake agent");
        }
        write_script(
            &bin,
            "gh",
            "printf '%s\\n' \"$*\" >> \"${0%/*}/../log/gh.calls\"",
        )
        .expect("fake gh");
        let repo = root.join("repo");
        fs::create_dir_all(&repo).expect("repo");
        let env = Self {
            sandbox,
            bin,
            log,
            repo,
        };
        env.git(&env.repo, &["init", "-q", "-b", "main"]);
        fs::write(env.repo.join("a.txt"), "a\n").expect("a");
        env.git(&env.repo, &["add", "-A"]);
        env.git(&env.repo, &["commit", "-q", "-m", "seed"]);
        env
    }

    fn root(&self) -> &Path {
        self.sandbox.root_dir()
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let out = self
            .sandbox
            .git_command(dir)
            .expect("git")
            .args(args)
            .output()
            .expect("git");
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn wells(&self, args: &[&str]) -> Output {
        self.sandbox
            .command(wells_bin())
            .args(args)
            .current_dir(&self.repo)
            .envs(self.sandbox.isolated_git_env().expect("git env"))
            .env("HOME", self.root().join("home"))
            .env("PATH", format!("{}:/usr/bin:/bin", self.bin.display()))
            .env("WELLS_CONFIG_DIR", self.root().join("config"))
            .env("WELLS_TEMPLATES_DIR", self.root().join("templates"))
            .env("WELLS_TEAMS_CONFIG_DIR", self.root().join("teams"))
            .env("WELLS_KEYCHAIN_COMMAND", self.bin.join("security"))
            .output()
            .expect("wells")
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.wells(args);
        assert!(out.status.success(), "wells {args:?}: {}", text(&out));
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.ok(args)).expect("json")
    }

    fn start_daemon(&mut self) {
        let out = self.wells(&["server", "start", "--json"]);
        assert!(out.status.success(), "server start: {}", text(&out));
        let status: Value = serde_json::from_slice(&out.stdout).expect("status");
        self.sandbox
            .track_pgid(status["pid"].as_u64().expect("pid") as u32);
    }

    fn stop_daemon(&mut self) {
        let out = self.wells(&["server", "stop", "--force", "--json"]);
        assert!(out.status.success(), "server stop: {}", text(&out));
        self.sandbox.assert_no_leaks().expect("no leaks");
    }

    fn logged(&self, file: &str) -> String {
        wait_for_file(&self.log.join(file), Duration::from_secs(5)).expect(file)
    }
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn canon(path: &str) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path))
}

#[test]
fn write_review_starts_lead_and_reviewer_in_one_new_worktree() {
    let mut env = Env::new(&["claude", "codex"]);
    env.start_daemon();
    let doc = env.json(&[
        "workflow",
        "run",
        "wells-write-review",
        "--task",
        "Add retry to the webhook sender",
        "--json",
    ]);
    assert_eq!(doc["team"]["name"], "write-review-add-retry-to-the-webhook");
    let members = doc["members"].as_array().expect("members");
    let names: Vec<&str> = members.iter().filter_map(|m| m["name"].as_str()).collect();
    assert_eq!(names, vec!["implementer", "reviewer"]);
    let tree = doc["worktree"].as_str().expect("worktree");
    assert!(
        tree.contains("/.worktrees/wells-write-review-add-retry"),
        "{tree}"
    );
    assert_eq!(canon(&env.logged("claude.cwd")), canon(tree));
    assert_eq!(canon(&env.logged("codex.cwd")), canon(tree));
    let lead = env.logged("claude.last");
    assert!(lead.starts_with("# Write + review"), "{lead}");
    assert!(
        lead.contains("## Task\nAdd retry to the webhook sender"),
        "{lead}"
    );
    let reviewer = env.logged("codex.last");
    assert!(reviewer.contains("You are the reviewer"), "{reviewer}");
    assert!(reviewer.contains("Stop after 3 rounds."), "{reviewer}");
    let status = env.ok(&["team", "status", "write-review-add-retry-to-the-webhook"]);
    assert!(status.contains("reviewer"), "{status}");
    env.stop_daemon();
}

#[test]
fn missing_agent_cli_fails_before_any_session_or_worktree() {
    let env = Env::new(&["claude", "codex"]);
    let out = env.wells(&[
        "workflow",
        "run",
        "wells-write-review",
        "--task",
        "x",
        "--input",
        "reviewer=gemini",
    ]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        text(&out).contains("not found on PATH: gemini"),
        "{}",
        text(&out)
    );
    assert!(!env.repo.join(".worktrees").exists());
    assert!(!env.sandbox.socket_path().exists(), "no daemon was started");
    let bad = env.wells(&[
        "workflow",
        "run",
        "wells-write-review",
        "--input",
        "reviewer=vim",
        "--task",
        "x",
    ]);
    assert_eq!(bad.status.code(), Some(2), "{}", text(&bad));
}

#[test]
fn parallel_starts_only_the_lead_and_workers_get_their_own_worktrees() {
    let mut env = Env::new(&["claude", "codex"]);
    env.start_daemon();
    let head = env.git(&env.repo, &["rev-parse", "HEAD"]);
    let doc = env.json(&[
        "workflow",
        "run",
        "wells-parallel",
        "--task",
        "Split the parser",
        "--input",
        "workers=4",
        "--input",
        "worker_agent=codex",
        "--json",
    ]);
    assert_eq!(doc["members"].as_array().map(Vec::len), Some(1));
    let team = doc["team"]["name"].as_str().expect("team").to_owned();
    let lead = env.logged("claude.last");
    assert!(lead.contains("- workers: 4"), "{lead}");
    assert!(
        lead.contains(&format!("wells/{team}/integration")),
        "{lead}"
    );
    assert_eq!(
        canon(&env.logged("claude.cwd")),
        canon(&env.repo.display().to_string())
    );
    env.ok(&[
        "team",
        "spawn",
        &team,
        "--agent",
        "codex",
        "--worktree",
        "--name",
        "w1",
        "--task",
        "part 1",
    ]);
    let worker_cwd = env.logged("codex.cwd");
    assert!(
        worker_cwd.ends_with(&format!(".worktrees/wells-{team}-w1")),
        "{worker_cwd}"
    );
    assert_eq!(env.git(&env.repo, &["rev-parse", "HEAD"]), head);
    assert_eq!(env.git(&env.repo, &["branch", "--show-current"]), "main");
    env.stop_daemon();
}

#[test]
fn project_workflows_need_trust_and_cannot_replace_builtins() {
    let env = Env::new(&["claude", "codex"]);
    let project = env.repo.join(".wells/skills");
    let skill = "---\nname: triage\ndescription: Weekly triage\n---\n\n# Triage\n";
    fs::create_dir_all(project.join("triage")).expect("dir");
    fs::write(project.join("triage/SKILL.md"), skill).expect("skill");
    fs::write(
        project.join("triage/workflow.json"),
        r#"{"schema":1,"title":"Weekly triage","recipe":"team.json","inputs":[{"name":"area","default":"api"}]}"#,
    )
    .expect("workflow");
    fs::write(
        project.join("triage/team.json"),
        r#"{"name":"triage-{{area}}","lead":{"agent":"claude","task":"Triage {{area}}"}}"#,
    )
    .expect("team");
    fs::create_dir_all(project.join("wells-parallel")).expect("dir");
    fs::write(
        project.join("wells-parallel/SKILL.md"),
        skill.replace("triage", "wells-parallel"),
    )
    .expect("shadow");
    fs::copy(
        project.join("triage/workflow.json"),
        project.join("wells-parallel/workflow.json"),
    )
    .expect("copy");

    let untrusted = env.wells(&["workflow", "run", "triage", "--dry-run"]);
    assert_eq!(untrusted.status.code(), Some(1), "{}", text(&untrusted));
    assert!(
        text(&untrusted).contains("wells skill trust triage --sha"),
        "{}",
        text(&untrusted)
    );
    let listing = env.ok(&["workflow", "ls"]);
    assert!(listing.contains("(untrusted)"), "{listing}");

    let show = env.json(&["skill", "show", "triage", "--json"]);
    let sha = show["tree_sha256"]
        .as_str()
        .or_else(|| show["skill"]["tree_sha256"].as_str())
        .expect("sha");
    env.ok(&["skill", "trust", "triage", "--sha", &sha[..12]]);
    let dry = env.ok(&["workflow", "run", "triage", "--dry-run"]);
    assert!(
        dry.contains("team      triage-api") && dry.contains("dry run: nothing started"),
        "{dry}"
    );

    let entries = env.json(&["workflow", "ls", "--json"]);
    let shadow = entries
        .as_array()
        .expect("entries")
        .iter()
        .find(|e| e["name"] == "wells-parallel" && e["scope"] == "project")
        .expect("shadow listed");
    assert!(
        shadow["invalid"]
            .as_str()
            .unwrap_or_default()
            .contains("reserved"),
        "{shadow}"
    );
    let builtin = env.ok(&[
        "workflow",
        "run",
        "wells-parallel",
        "--task",
        "x",
        "--dry-run",
    ]);
    assert!(
        builtin.contains("workflow  wells-parallel (built-in)"),
        "{builtin}"
    );
}

#[test]
fn issue_to_pr_names_worktree_and_team_after_the_jira_issue() {
    let mut env = Env::new(&["claude"]);
    let jira = FakeJira::start().expect("jira");
    jira.set_knobs(JiraKnobs {
        expected_auth: Some(format!("Bearer {FAKE_JIRA_TOKEN}")),
        ..JiraKnobs::default()
    });
    let security = write_fake_security(&env.bin).expect("security");
    let config =
        JiraConfig::new(&jira.base_url(), Some(JiraFlavor::DataCenter), None).expect("cfg");
    save_config(&env.root().join("config"), &config).expect("save");
    Keychain::with_program(security)
        .store(&config.keychain_account(), FAKE_JIRA_TOKEN)
        .expect("store");
    env.start_daemon();
    let doc = env.json(&[
        "workflow",
        "run",
        "wells-issue-to-pr",
        "--input",
        "issue=AB-1",
        "--json",
    ]);
    assert_eq!(doc["team"]["name"], "AB-1");
    let tree = doc["worktree"].as_str().expect("worktree");
    assert!(tree.ends_with("/.worktrees/AB-1-fix-login-crash"), "{tree}");
    assert_eq!(
        env.git(&env.repo, &["branch", "--list", "AB-1-fix-login-crash"])
            .trim_start_matches("+ ")
            .trim(),
        "AB-1-fix-login-crash"
    );
    let lead = env.logged("claude.last");
    assert!(
        lead.contains("## Issue\nWork on Jira issue AB-1: Fix login crash"),
        "{lead}"
    );
    assert!(lead.contains("wells desktop run git.create_pr"), "{lead}");
    assert!(!env.log.join("gh.calls").exists(), "gh was never called");
    assert!(
        env.git(&env.repo, &["remote"]).is_empty(),
        "nothing to push to"
    );
    assert!(jira.writes().is_empty(), "starting never writes to Jira");
    env.stop_daemon();
}

#[test]
fn team_up_reads_recipe_members_with_templates() {
    let mut env = Env::new(&["codex"]);
    fs::create_dir_all(env.root().join("teams")).expect("teams");
    fs::write(
        env.root().join("teams/review.json"),
        r#"{"name":"review-team","workers":[{"agent":"codex","name":"checker","template":"checker","task":"Check the diff"}]}"#,
    )
    .expect("recipe");
    fs::create_dir_all(env.root().join("templates")).expect("templates");
    fs::write(env.root().join("templates/checker.md"), "Checker body.\n").expect("template");
    env.start_daemon();
    let out = env.ok(&[
        "team",
        "up",
        "review",
        "--cwd",
        &env.repo.display().to_string(),
    ]);
    assert!(out.contains("started team review-team"), "{out}");
    assert_eq!(env.logged("codex.last"), "Checker body.\n\nCheck the diff");
    env.stop_daemon();
}
