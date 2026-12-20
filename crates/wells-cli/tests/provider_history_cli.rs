use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::Value;
use wells_core::SessionRecord;
use wells_core::persist::record_path;
use wells_core::statefile::write_json_atomic;
use wells_protocol::{
    AgentKind, AgentState, AgentStatus, DEFAULT_COLS, DEFAULT_ROWS, ProcessState, SessionId,
    SessionInfo, SessionMeta,
};
use wells_test_harness::{FixtureSession, TestSandbox, write_claude_session, write_codex_session};

const CLAUDE_ID: &str = "c-f59-cli";
const CODEX_ID: &str = "0199a1b2-c3d4-4e5f-8a9b-0c1d2e3f4a5b";

fn wells_bin() -> &'static str {
    env!("CARGO_BIN_EXE_wells")
}

struct Fx {
    sandbox: TestSandbox,
}

impl Fx {
    fn new() -> Self {
        let fx = Self {
            sandbox: TestSandbox::new().expect("sandbox"),
        };
        fs::create_dir_all(fx.home()).expect("home");
        let claude = FixtureSession {
            reply: "export OPENAI_API_KEY=sk-proj-abcdefghijklmnopqrstu",
            ..FixtureSession::new(CLAUDE_ID, "/w/app", "Fix the login page")
        };
        write_claude_session(&fx.provider("claude"), &claude).expect("claude");
        write_codex_session(
            &fx.provider("codex"),
            &FixtureSession::new(CODEX_ID, "/w/api", "Add retries"),
        )
        .expect("codex");
        fx
    }

    fn home(&self) -> PathBuf {
        self.sandbox.root_dir().join("home")
    }

    fn provider(&self, name: &str) -> PathBuf {
        self.sandbox.root_dir().join("providers").join(name)
    }

    fn wells(&self, args: &[&str]) -> Output {
        self.sandbox
            .command(wells_bin())
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.home())
            .env("WELLS_CLAUDE_HISTORY_DIR", self.provider("claude"))
            .env("WELLS_CODEX_HISTORY_DIR", self.provider("codex"))
            .args(args)
            .output()
            .expect("run wells")
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut args = args.to_vec();
        args.push("--json");
        let out = self.wells(&args);
        assert!(out.status.success(), "wells {args:?}: {out:?}");
        serde_json::from_slice(&out.stdout).expect("json")
    }

    fn snapshot(&self) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        let mut stack = vec![self.sandbox.root_dir().join("providers")];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir).expect("dir").flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    out.push((path.clone(), fs::read(&path).expect("read")));
                }
            }
        }
        out.sort();
        out
    }

    fn write_wells_record(&self) {
        let info = SessionInfo {
            id: SessionId::new("w-cli"),
            address: None,
            name: Some("app-work".to_owned()),
            labels: BTreeMap::new(),
            command: vec!["claude".to_owned()],
            cwd: "/w/app".to_owned(),
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            created_at_ms: 5,
            process: ProcessState::Exited {
                exit_code: Some(0),
                signal: None,
                exited_at_ms: 6,
            },
            status: AgentStatus {
                state: AgentState::Idle,
                app: None,
                message: None,
                updated_at_ms: 5,
                attention: None,
            },
            meta: SessionMeta {
                agent_kind: Some(AgentKind::Claude),
                agent_session_hash: Some(CLAUDE_ID.to_owned()),
                ..SessionMeta::default()
            },
        };
        let record = SessionRecord::from_spawn(&info, 5);
        let path = record_path(self.sandbox.state_dir(), &record.id).expect("path");
        write_json_atomic(&path, &record).expect("record");
    }

    fn index(&self) -> PathBuf {
        self.sandbox.state_dir().join("provider_history.json")
    }
}

fn assert_all_off(sources: &Value) {
    let list = sources["sources"].as_array().expect("list");
    assert!(list.iter().all(|s| s["enabled"] == false));
}

fn handles(rows: &Value) -> Vec<(String, Vec<String>)> {
    rows["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| {
            let badges = row["badges"].as_array().expect("badges");
            (
                row["handle"].as_str().expect("handle").to_owned(),
                badges
                    .iter()
                    .map(|b| b.as_str().unwrap_or_default().to_owned())
                    .collect(),
            )
        })
        .collect()
}

fn assert_codex_filters_and_rescan(fx: &Fx) {
    fx.json(&["history", "sources", "--enable", "codex"]);
    let codex = fx.json(&[
        "history",
        "merged",
        "--provider",
        "codex",
        "--folder",
        "/w/api",
    ]);
    assert_eq!(handles(&codex)[0].0, format!("codex:{CODEX_ID}"));
    let imported = fx.json(&[
        "history", "merged", "--source", "imported", "--query", "RETRIES",
    ]);
    assert_eq!(handles(&imported).len(), 1);
    let rescan = fx.json(&["history", "scan"]);
    assert_eq!(rescan["read"], 0, "unchanged transcripts are not reread");
}

#[test]
fn import_is_opt_in_read_only_and_merges_with_wells_records() {
    let fx = Fx::new();
    fx.write_wells_record();
    let before = fx.snapshot();
    let sources = fx.json(&["history", "sources"]);
    assert_all_off(&sources);
    let merged = fx.json(&["history", "merged"]);
    assert_eq!(
        handles(&merged),
        [(format!("claude:{CLAUDE_ID}"), vec!["Wells".to_owned()])]
    );
    assert!(
        !fx.index().exists(),
        "nothing is read or indexed before opting in"
    );

    let enabled = fx.json(&["history", "sources", "--enable", "claude"]);
    assert_eq!(enabled["sources"][0]["sessions"], 1);
    assert_eq!(enabled["sources"][1]["enabled"], false);
    let merged = fx.json(&["history", "merged"]);
    let both = vec!["Wells".to_owned(), "Claude Code".to_owned()];
    assert_eq!(handles(&merged), [(format!("claude:{CLAUDE_ID}"), both)]);
    assert_eq!(
        merged["rows"][0]["resume_command"],
        format!("cd /w/app && claude --resume {CLAUDE_ID}")
    );

    assert_codex_filters_and_rescan(&fx);

    let index = fs::read_to_string(fx.index()).expect("index");
    assert!(
        !index.contains("export OPENAI_API_KEY"),
        "no transcript text in the index"
    );
    assert_eq!(fx.snapshot(), before, "provider folders are never modified");
}

#[test]
fn show_is_redacted_and_forget_turns_every_source_off() {
    let fx = Fx::new();
    let before = fx.snapshot();
    fx.json(&["history", "sources", "--enable", "claude"]);
    let shown = fx.json(&["history", "show", "claude", CLAUDE_ID]);
    let texts: Vec<&str> = shown["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .filter_map(|m| m["text"].as_str())
        .collect();
    assert_eq!(
        texts,
        ["Fix the login page", "export OPENAI_API_KEY=[REDACTED]"]
    );
    assert!(!shown.to_string().contains("sk-proj-"));
    assert_eq!(
        shown["resume_command"],
        format!("cd /w/app && claude --resume {CLAUDE_ID}")
    );

    let not_imported = fx.wells(&["history", "show", "codex", CODEX_ID]);
    assert!(!not_imported.status.success());
    assert!(String::from_utf8_lossy(&not_imported.stderr).contains("--enable codex"));
    let bad = fx.wells(&["history", "sources", "--enable", "gemini"]);
    assert!(!bad.status.success());

    let forgot = fx.json(&["history", "forget"]);
    assert_eq!(forgot["forgotten"], true);
    assert!(!fx.index().exists());
    let sources = fx.json(&["history", "sources"]);
    assert_all_off(&sources);
    let legacy = fx.wells(&["history", "--limit", "1"]);
    assert!(
        legacy.status.success(),
        "plain `wells history` is unchanged"
    );
    assert_eq!(fx.snapshot(), before);
    assert!(Path::new(&fx.provider("claude")).is_dir());
}
