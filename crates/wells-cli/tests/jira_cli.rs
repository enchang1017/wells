use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use wells_app::issues::{ensure_issue_worktree, plan_issue_start};
use wells_app::review::ReviewOptions;
use wells_core::AgentRegistry;
use wells_core::jira::{
    JiraConfig, JiraEnv, JiraError, JiraFlavor, JiraSession, Keychain, LedgerState, WriteIntent,
    WriteLedger, WriteOutcome, execute_write, save_config,
};
use wells_protocol::AgentKind;
use wells_test_harness::{
    FAKE_JIRA_TOKEN, FakeJira, JiraKnobs, TestSandbox, write_fake_security, write_script,
};

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

struct Site<'a> {
    sandbox: &'a TestSandbox,
    jira: FakeJira,
    bin: PathBuf,
}

impl<'a> Site<'a> {
    fn new(sandbox: &'a TestSandbox) -> Self {
        let bin = sandbox.root_dir().join("fake-bin");
        write_fake_security(&bin).expect("security");
        let jira = FakeJira::start().expect("jira");
        jira.set_knobs(JiraKnobs {
            expected_auth: Some(format!("Bearer {FAKE_JIRA_TOKEN}")),
            ..JiraKnobs::default()
        });
        Self { sandbox, jira, bin }
    }

    fn config_dir(&self) -> PathBuf {
        self.sandbox.root_dir().join("config")
    }

    fn search_path(&self) -> String {
        format!("{}:/usr/bin:/bin", self.bin.display())
    }

    fn env(&self) -> JiraEnv {
        JiraEnv {
            config_dir: Some(self.config_dir()),
            keychain: Keychain::with_program(self.bin.join("security")),
            search_path: self.search_path(),
            timeout: Duration::from_secs(2),
            use_acli: true,
        }
    }

    fn config(&self) -> JiraConfig {
        JiraConfig::new(&self.jira.base_url(), Some(JiraFlavor::DataCenter), None).expect("config")
    }

    fn login(&self) {
        save_config(&self.config_dir(), &self.config()).expect("save");
        self.env()
            .keychain
            .store(&self.config().keychain_account(), FAKE_JIRA_TOKEN)
            .expect("store");
    }

    fn wells(&self, args: &[&str], stdin: &str) -> Output {
        let mut command = self.sandbox.command(wells_bin());
        command
            .args(args)
            .env("HOME", self.sandbox.root_dir())
            .env("PATH", self.search_path())
            .env("WELLS_CONFIG_DIR", self.config_dir())
            .env("WELLS_KEYCHAIN_COMMAND", self.bin.join("security"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().expect("wells");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(stdin.as_bytes())
            .expect("write stdin");
        child.wait_with_output().expect("output")
    }
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn login_status_logout_keep_the_token_in_the_keychain_only() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let site = Site::new(&sandbox);
    let url = site.jira.base_url();
    let wrong = site.wells(
        &["jira", "login", "--url", &url, "--flavor", "dc"],
        "nope\n",
    );
    assert_eq!(wrong.status.code(), Some(1), "{}", text(&wrong));
    assert!(
        text(&wrong).contains("rejected the login (401)"),
        "{}",
        text(&wrong)
    );
    assert!(
        !site.config_dir().join("jira.json").exists(),
        "nothing saved on failure"
    );

    let login = site.wells(
        &["jira", "login", "--url", &url, "--flavor", "dc"],
        &format!("{FAKE_JIRA_TOKEN}\n"),
    );
    assert!(login.status.success(), "{}", text(&login));
    assert!(text(&login).contains("as Ada Lovelace"), "{}", text(&login));
    let config = fs::read_to_string(site.config_dir().join("jira.json")).expect("config");
    assert!(
        config.contains(&url) && !config.contains(FAKE_JIRA_TOKEN),
        "{config}"
    );
    let security_log = fs::read_to_string(site.bin.join("security.log")).expect("log");
    assert!(
        !security_log.contains(FAKE_JIRA_TOKEN),
        "token never on argv: {security_log}"
    );
    assert!(security_log.lines().any(|l| l == "-i"), "{security_log}");

    let status = site.wells(&["jira", "status", "--json"], "");
    assert!(status.status.success(), "{}", text(&status));
    let value: Value = serde_json::from_slice(&status.stdout).expect("json");
    assert_eq!(value["configured"], true);
    assert_eq!(value["token_stored"], true);
    assert_eq!(value["acli"], Value::Null);
    assert_eq!(value["check"]["ok"], true);
    assert!(
        value["check"]["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("Ada Lovelace")
    );
    assert!(!String::from_utf8_lossy(&status.stdout).contains(FAKE_JIRA_TOKEN));

    let logout = site.wells(&["jira", "logout"], "");
    assert!(logout.status.success(), "{}", text(&logout));
    assert!(
        text(&logout).contains("removed from the Keychain"),
        "{}",
        text(&logout)
    );
    let after = site.wells(&["jira", "status", "--offline"], "");
    assert_eq!(after.status.code(), Some(1));
    assert!(text(&after).contains("not set up"), "{}", text(&after));
    let cloud = site.wells(
        &["jira", "login", "--url", "https://acme.atlassian.net"],
        "tok\n",
    );
    assert!(text(&cloud).contains("needs --email"), "{}", text(&cloud));
    let insecure = site.wells(
        &[
            "jira",
            "login",
            "--url",
            "http://jira.example.com",
            "--flavor",
            "dc",
        ],
        "tok\n",
    );
    assert!(
        text(&insecure).contains("must use https"),
        "{}",
        text(&insecure)
    );
}

#[test]
fn rest_reads_and_searches_against_a_loopback_site() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let site = Site::new(&sandbox);
    assert_eq!(
        JiraSession::connect(&site.env()).err(),
        Some(JiraError::NotConfigured)
    );
    save_config(&site.config_dir(), &site.config()).expect("save");
    assert_eq!(
        JiraSession::connect(&site.env()).err(),
        Some(JiraError::NoToken)
    );
    site.login();
    let session = JiraSession::connect(&site.env()).expect("session");
    assert_eq!(session.source_label(), "REST");
    let mine: Vec<String> = session
        .search("")
        .expect("mine")
        .into_iter()
        .map(|i| i.key)
        .collect();
    assert_eq!(mine, ["AB-1"]);
    assert_eq!(session.search("DARK").expect("text")[0].key, "AB-2");
    let issue = session.issue("AB-3").expect("issue");
    assert_eq!(
        (issue.status.as_str(), issue.description.as_str()),
        ("Done", "Details for AB-3.\nSecond line.")
    );
    assert!(matches!(
        session.issue("AB-404"),
        Err(JiraError::NotFound(_))
    ));
    assert!(matches!(session.issue("../etc"), Err(JiraError::Failed(_))));
    let transitions = session.transitions("AB-1").expect("transitions");
    assert_eq!(transitions.len(), 2);
    let requests = site.jira.requests();
    assert!(
        requests
            .iter()
            .all(|r| r.header("authorization") == Some(&format!("Bearer {FAKE_JIRA_TOKEN}")))
    );
    assert!(
        requests
            .iter()
            .any(|r| r.path() == "/rest/api/2/search" && r.query("fields").is_some())
    );
    assert!(site.jira.writes().is_empty());

    site.jira.set_knobs(JiraKnobs {
        delay_all: Duration::from_millis(1500),
        ..JiraKnobs::default()
    });
    let slow = JiraSession::connect(&JiraEnv {
        timeout: Duration::from_secs(1),
        ..site.env()
    })
    .expect("slow");
    let started = Instant::now();
    assert_eq!(slow.issue("AB-1").err(), Some(JiraError::TimedOut(1)));
    assert!(started.elapsed() < Duration::from_secs(4));
    let closed = std::net::TcpListener::bind("127.0.0.1:0").expect("port");
    let dead_url = format!("http://{}", closed.local_addr().expect("addr"));
    drop(closed);
    let dead = JiraConfig::new(&dead_url, Some(JiraFlavor::DataCenter), None).expect("dead");
    let dead_dir = sandbox.root_dir().join("dead-config");
    save_config(&dead_dir, &dead).expect("save");
    site.env()
        .keychain
        .store(&dead.keychain_account(), FAKE_JIRA_TOKEN)
        .expect("store");
    let down = JiraSession::connect(&JiraEnv {
        config_dir: Some(dead_dir),
        ..site.env()
    })
    .expect("down");
    assert!(
        matches!(down.search(""), Err(JiraError::Network(_))),
        "{:?}",
        down.search("")
    );
}

#[test]
fn confirmed_writes_dedupe_retries_and_report_denial() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let site = Site::new(&sandbox);
    site.login();
    let env = JiraEnv {
        timeout: Duration::from_secs(1),
        ..site.env()
    };
    let session = JiraSession::connect(&env).expect("session");
    let ledger_path = sandbox.state_dir().join("jira-writes.json");
    let mut ledger = WriteLedger::open(Some(&ledger_path));

    let assign = WriteIntent::AssignToMe {
        key: "AB-2".to_owned(),
    };
    let id = assign.dedup_id("n1");
    assert_eq!(
        execute_write(&session, &mut ledger, &assign, &id),
        Ok(WriteOutcome::Sent)
    );
    assert_eq!(
        execute_write(&session, &mut ledger, &assign, &id),
        Ok(WriteOutcome::AlreadyDone)
    );
    assert_eq!(
        site.jira.writes().len(),
        1,
        "a repeated confirm is not re-sent"
    );

    site.jira.set_knobs(JiraKnobs {
        expected_auth: Some(format!("Bearer {FAKE_JIRA_TOKEN}")),
        comment_delay: Duration::from_millis(1500),
        ..JiraKnobs::default()
    });
    let comment =
        WriteIntent::comment("AB-2", "Done in branch AB-2-add-dark-mode").expect("comment");
    let id = comment.dedup_id("n2");
    assert_eq!(
        execute_write(&session, &mut ledger, &comment, &id),
        Err(JiraError::TimedOut(1))
    );
    assert_eq!(
        WriteLedger::open(Some(&ledger_path)).state(&id),
        Some(LedgerState::Pending)
    );
    let mut reopened = WriteLedger::open(Some(&ledger_path));
    assert_eq!(
        execute_write(&session, &mut reopened, &comment, &id),
        Ok(WriteOutcome::AlreadyDone)
    );
    assert_eq!(
        site.jira.comments("AB-2").len(),
        1,
        "retry after restart is not posted twice"
    );

    site.jira.set_knobs(JiraKnobs {
        deny_writes: true,
        ..JiraKnobs::default()
    });
    let transition = WriteIntent::Transition {
        key: "AB-2".into(),
        id: "21".into(),
        name: "Start progress".into(),
        to_status: "In Progress".into(),
    };
    let id = transition.dedup_id("n4");
    let denied = execute_write(&session, &mut reopened, &transition, &id).expect_err("denied");
    assert!(
        matches!(&denied, JiraError::NoPermission(m) if m.contains("do not have permission")),
        "{denied:?}"
    );
    assert_eq!(
        reopened.state(&id),
        None,
        "a denied write is forgotten so it can be retried"
    );
    let status = site
        .jira
        .issue("AB-2")
        .and_then(|i| i.pointer("/fields/status/name").cloned());
    assert_eq!(status, Some(Value::from("To Do")));
}

const FAKE_ACLI: &str = r#"printf '%s\n' "$*" >> "${0%/*}/acli.log"
case "$1 $2 $3" in
  "jira auth status") [ -f "${0%/*}/acli.loggedin" ] || { echo "not logged in" >&2; exit 1; } ;;
  "jira workitem search") printf '[{"key":"AB-7","fields":{"summary":"From acli","status":{"name":"To Do","statusCategory":{"key":"new"}}}}]\n' ;;
  "jira workitem view") printf '{"key":"%s","fields":{"summary":"Viewed by acli","status":{"name":"To Do"}}}\n' "$4" ;;
  *) exit 2 ;;
esac"#;

#[test]
fn acli_is_used_for_reads_and_rest_stays_the_only_writer() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let site = Site::new(&sandbox);
    write_script(&site.bin, "acli", FAKE_ACLI).expect("acli");
    assert_eq!(
        JiraSession::connect(&site.env()).err(),
        Some(JiraError::NotConfigured),
        "acli without login is ignored"
    );
    fs::write(site.bin.join("acli.loggedin"), "").expect("login");
    let read_only = JiraSession::connect(&site.env()).expect("acli");
    assert_eq!(read_only.source_label(), "acli (read-only)");
    assert_eq!(read_only.search("").expect("search")[0].key, "AB-7");
    assert_eq!(
        read_only.issue("AB-9").expect("view").summary,
        "Viewed by acli"
    );
    let mut ledger = WriteLedger::default();
    let assign = WriteIntent::AssignToMe { key: "AB-2".into() };
    assert_eq!(
        execute_write(&read_only, &mut ledger, &assign, "x"),
        Err(JiraError::NoToken)
    );

    site.login();
    let both = JiraSession::connect(&site.env()).expect("both");
    assert_eq!(both.source_label(), "acli + REST");
    assert_eq!(both.search("").expect("search")[0].key, "AB-7");
    assert!(
        site.jira
            .requests()
            .iter()
            .all(|r| r.path() != "/rest/api/2/search"),
        "reads go through acli"
    );
    let log = fs::read_to_string(site.bin.join("acli.log")).expect("log");
    assert!(log.contains("jira workitem search --jql assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC --limit 50 --json"), "{log}");
    assert_eq!(
        execute_write(&both, &mut ledger, &assign, "y"),
        Ok(WriteOutcome::Sent)
    );
    assert!(
        log.lines().all(|l| l == "jira auth status"
            || l.starts_with("jira workitem search ")
            || l.starts_with("jira workitem view ")),
        "acli only reads: {log}"
    );
    fs::remove_file(site.bin.join("acli.loggedin")).expect("logout");
    assert_eq!(
        JiraSession::connect(&site.env())
            .expect("rest")
            .source_label(),
        "REST"
    );
}

fn git(sandbox: &TestSandbox, dir: &Path, args: &[&str]) {
    let out = sandbox
        .git_command(dir)
        .expect("git")
        .args(args)
        .output()
        .expect("git");
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

#[test]
fn issue_start_passes_the_issue_to_the_agent_in_its_own_worktree() {
    let sandbox = TestSandbox::new().expect("sandbox");
    let site = Site::new(&sandbox);
    site.login();
    let repo = sandbox.root_dir().join("repo");
    fs::create_dir_all(&repo).expect("repo");
    git(&sandbox, &repo, &["init", "-q", "-b", "main"]);
    fs::write(repo.join("a.txt"), "a\n").expect("a");
    git(&sandbox, &repo, &["add", "-A"]);
    git(&sandbox, &repo, &["commit", "-q", "-m", "seed"]);
    let agent = write_script(
        &site.bin,
        "agent",
        "printf '%s\\n---\\n' \"$PWD\" \"$@\" > \"${0%/*}/agent.args\"",
    )
    .expect("agent");
    let templates = repo.join(".wells").join("templates");
    fs::create_dir_all(&templates).expect("templates");
    fs::write(
        templates.join("issue.md"),
        format!(
            "---\ncommand: [\"{}\"]\n---\nRun the tests first.\n",
            agent.display()
        ),
    )
    .expect("template");

    let issue = JiraSession::connect(&site.env())
        .expect("session")
        .issue("AB-1")
        .expect("issue");
    let options = ReviewOptions {
        search_path: site.bin.display().to_string(),
        env: sandbox.isolated_git_env().expect("env"),
        ..ReviewOptions::default()
    };
    let branch = wells_core::jira::branch_name(&issue.key, &issue.summary);
    let tree = ensure_issue_worktree(&repo, &branch, &options).expect("worktree");
    assert_eq!(branch, "AB-1-fix-login-crash");
    let url = format!("{}/browse/AB-1", site.jira.base_url());
    let plan = plan_issue_start(
        &issue,
        Some(&url),
        &repo,
        None,
        AgentKind::Claude,
        &AgentRegistry::builtin(),
    )
    .expect("plan");
    assert_eq!(
        Path::new(&plan.command[0]),
        agent.as_path(),
        "only the fake agent may run"
    );
    let status = Command::new(&plan.command[0])
        .args(&plan.command[1..])
        .env_clear()
        .env("PATH", &site.bin)
        .current_dir(&tree.path)
        .status()
        .expect("agent");
    assert!(status.success());
    let args = fs::read_to_string(site.bin.join("agent.args")).expect("args");
    assert!(
        args.contains("/.worktrees/AB-1-fix-login-crash\n---\n"),
        "{args}"
    );
    assert!(args.contains("Run the tests first.\n\nWork on Jira issue AB-1: Fix login crash\nIssue: http://127.0.0.1:"), "{args}");
    assert!(
        args.contains("Description:\nDetails for AB-1.\nSecond line."),
        "{args}"
    );
    assert!(
        site.jira.writes().is_empty(),
        "starting work never writes to Jira"
    );
}
