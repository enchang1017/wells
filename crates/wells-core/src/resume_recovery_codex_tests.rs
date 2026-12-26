use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use serde_json::json;
use wells_protocol::{
    AgentKind, AgentState, AgentStatus, ProcessState, SessionId, SessionInfo, SessionMeta,
};
use wells_test_harness::TestSandbox;

use super::*;
use crate::provider_history::parse_rfc3339_ms;
use crate::team_revive::{ReviveCandidate, ReviveSummary};

const ID_A: &str = "0199aaaa-1111-7111-8111-111111111111";
const ID_B: &str = "0199bbbb-2222-7222-8222-222222222222";
const T0: u64 = 1_796_083_200_000;
const MIN: u64 = 60_000;

fn ms(raw: &str) -> u64 {
    parse_rfc3339_ms(raw).expect("timestamp")
}

fn codex_record(id: &str, cwd: &str, start: u64, end: u64) -> SessionRecord {
    let info = SessionInfo {
        id: SessionId::new(id),
        address: None,
        name: Some(format!("{id}-name")),
        labels: BTreeMap::new(),
        command: vec!["codex".into()],
        cwd: cwd.into(),
        cols: 80,
        rows: 24,
        created_at_ms: start,
        process: ProcessState::Running { pid: 10 },
        status: AgentStatus {
            state: AgentState::Idle,
            app: None,
            message: None,
            updated_at_ms: start,
            attention: None,
        },
        meta: SessionMeta::default(),
    };
    let mut record = SessionRecord::from_spawn(&info, start);
    record.process = ProcessState::Exited {
        exit_code: None,
        signal: Some("SIGHUP".into()),
        exited_at_ms: end,
    };
    record.meta.agent_kind = Some(AgentKind::Codex);
    record
}

struct Rollout<'a> {
    day: &'a str,
    id: &'a str,
    cwd: Option<&'a str>,
    start: &'a str,
    mtime_ms: u64,
}

fn write_rollout(root: &Path, r: &Rollout<'_>) -> PathBuf {
    let dir = r.day.split('-').fold(root.to_path_buf(), |d, p| d.join(p));
    std::fs::create_dir_all(&dir).expect("day dir");
    let path = dir.join(format!("rollout-{}T10-00-00-{}.jsonl", r.day, r.id));
    let mut meta = json!({"id": r.id, "timestamp": r.start, "source": "cli"});
    if let Some(cwd) = r.cwd {
        meta["cwd"] = json!(cwd);
    }
    let lines = [
        json!({"timestamp": r.start, "type": "session_meta", "payload": meta}),
        json!({"timestamp": r.start, "type": "response_item",
               "payload": {"type":"message","role":"user","content":[{"type":"input_text","text":"hi"}]}}),
    ];
    let body: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(&path, body).expect("rollout");
    let file = std::fs::File::options()
        .write(true)
        .open(&path)
        .expect("open");
    file.set_modified(UNIX_EPOCH + Duration::from_millis(r.mtime_ms))
        .expect("mtime");
    path
}

fn at<'a>(id: &'a str, cwd: &'a str, start: &'a str, mtime_ms: u64) -> Rollout<'a> {
    Rollout {
        day: "2026-12-01",
        id,
        cwd: Some(cwd),
        start,
        mtime_ms,
    }
}

struct Fixture {
    sandbox: TestSandbox,
    cwd: String,
}

impl Fixture {
    fn new() -> Self {
        let sandbox = TestSandbox::new().expect("sandbox");
        let repo = sandbox.root_dir().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let cwd = repo.to_string_lossy().into_owned();
        Self { sandbox, cwd }
    }

    fn root(&self) -> PathBuf {
        self.sandbox.root_dir().join("codex-home").join("sessions")
    }

    fn roots(&self) -> RecoveryRoots {
        RecoveryRoots {
            claude_projects: None,
            codex_sessions: Some(self.root()),
        }
    }

    fn me(&self) -> SessionRecord {
        codex_record("s1", &self.cwd, T0, T0 + 180 * MIN)
    }

    fn recover(&self, record: &SessionRecord, records: &[SessionRecord]) -> Recovery {
        recover_hash(record, records, &self.roots())
    }
}

#[test]
fn rollout_in_the_lifetime_day_and_cwd_is_found() {
    let fx = Fixture::new();
    write_rollout(
        &fx.root(),
        &at(ID_A, &fx.cwd, "2026-12-01T00:10:00.000Z", T0 + 20 * MIN),
    );
    let me = fx.me();
    let spans = codex_transcripts(&fx.root(), &me);
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].start_ms, ms("2026-12-01T00:10:00Z"));
    assert_eq!(spans[0].end_ms, T0 + 20 * MIN);
    assert_eq!(spans[0].cwd.as_deref(), Some(fx.cwd.as_str()));
    assert_eq!(
        fx.recover(&me, std::slice::from_ref(&me)),
        Recovery::Found(ID_A.into())
    );
}

#[test]
fn rollouts_from_other_or_unknown_cwds_are_ignored() {
    let fx = Fixture::new();
    let start = "2026-12-01T00:10:00.000Z";
    write_rollout(&fx.root(), &at(ID_A, "/elsewhere", start, T0 + 20 * MIN));
    let mut no_cwd = at(ID_B, &fx.cwd, start, T0 + 20 * MIN);
    no_cwd.cwd = None;
    write_rollout(&fx.root(), &no_cwd);
    let me = fx.me();
    assert!(codex_transcripts(&fx.root(), &me).is_empty());
    assert_eq!(fx.recover(&me, &[]), Recovery::NotFound);
}

#[test]
fn day_folders_outside_the_lifetime_are_not_scanned() {
    let fx = Fixture::new();
    let mut far = at(ID_A, &fx.cwd, "2026-12-01T01:00:00.000Z", T0 + 70 * MIN);
    far.day = "2026-11-20";
    write_rollout(&fx.root(), &far);
    let mut next_day = at(ID_B, &fx.cwd, "2026-12-01T00:30:00.000Z", T0 + 40 * MIN);
    next_day.day = "2026-12-02";
    write_rollout(&fx.root(), &next_day);
    assert_eq!(fx.recover(&fx.me(), &[]), Recovery::Found(ID_B.into()));
}

#[test]
fn rollouts_untouched_since_before_the_session_are_skipped() {
    let fx = Fixture::new();
    write_rollout(
        &fx.root(),
        &at(ID_A, &fx.cwd, "2026-11-30T23:00:00.000Z", T0 - 30 * MIN),
    );
    assert!(codex_transcripts(&fx.root(), &fx.me()).is_empty());
}

#[test]
fn concurrent_rollouts_in_the_same_cwd_are_ambiguous() {
    let fx = Fixture::new();
    write_rollout(
        &fx.root(),
        &at(ID_A, &fx.cwd, "2026-12-01T00:10:00.000Z", T0 + 40 * MIN),
    );
    write_rollout(
        &fx.root(),
        &at(ID_B, &fx.cwd, "2026-12-01T00:20:00.000Z", T0 + 50 * MIN),
    );
    assert_eq!(fx.recover(&fx.me(), &[]), Recovery::Ambiguous);
}

#[test]
fn sequential_rollouts_pick_the_latest() {
    let fx = Fixture::new();
    write_rollout(
        &fx.root(),
        &at(ID_A, &fx.cwd, "2026-12-01T00:10:00.000Z", T0 + 20 * MIN),
    );
    write_rollout(
        &fx.root(),
        &at(ID_B, &fx.cwd, "2026-12-01T00:30:00.000Z", T0 + 50 * MIN),
    );
    assert_eq!(fx.recover(&fx.me(), &[]), Recovery::Found(ID_B.into()));
}

#[test]
fn rollout_claimed_by_another_record_is_skipped() {
    let fx = Fixture::new();
    write_rollout(
        &fx.root(),
        &at(ID_A, &fx.cwd, "2026-12-01T00:10:00.000Z", T0 + 20 * MIN),
    );
    let me = fx.me();
    let mut owner = codex_record("s0", &fx.cwd, T0, T0 + 30 * MIN);
    owner.meta.agent_session_hash = Some(ID_A.into());
    assert_eq!(fx.recover(&me, &[me.clone(), owner]), Recovery::NotFound);
}

#[test]
fn competing_hashless_codex_record_is_ambiguous_but_claude_is_not() {
    let fx = Fixture::new();
    write_rollout(
        &fx.root(),
        &at(ID_A, &fx.cwd, "2026-12-01T00:10:00.000Z", T0 + 20 * MIN),
    );
    let me = fx.me();
    let rival = codex_record("s2", &fx.cwd, T0, T0 + 60 * MIN);
    assert_eq!(fx.recover(&me, &[me.clone(), rival]), Recovery::Ambiguous);
    let mut claude = codex_record("s3", &fx.cwd, T0, T0 + 60 * MIN);
    claude.meta.agent_kind = Some(AgentKind::Claude);
    claude.command = vec!["claude".into()];
    assert_eq!(
        fx.recover(&me, &[me.clone(), claude]),
        Recovery::Found(ID_A.into())
    );
}

#[test]
fn rollout_recorded_under_the_real_path_of_a_symlinked_cwd_is_found() {
    let fx = Fixture::new();
    let link = fx.sandbox.root_dir().join("link-repo");
    std::os::unix::fs::symlink(&fx.cwd, &link).expect("symlink");
    let real = std::fs::canonicalize(&fx.cwd)
        .expect("canonical")
        .to_string_lossy()
        .into_owned();
    write_rollout(
        &fx.root(),
        &at(ID_A, &real, "2026-12-01T00:10:00.000Z", T0 + 20 * MIN),
    );
    let me = codex_record("s1", &link.to_string_lossy(), T0, T0 + 180 * MIN);
    assert_eq!(fx.recover(&me, &[]), Recovery::Found(ID_A.into()));
}

#[test]
fn recover_record_fills_only_hashless_codex_records_with_a_root() {
    let fx = Fixture::new();
    write_rollout(
        &fx.root(),
        &at(ID_A, &fx.cwd, "2026-12-01T00:10:00.000Z", T0 + 20 * MIN),
    );
    let me = fx.me();
    let found = recover_record(&me, &[], &fx.roots());
    assert_eq!(found.meta.agent_session_hash.as_deref(), Some(ID_A));
    assert_eq!(recover_record(&me, &[], &RecoveryRoots::default()), me);
    let mut hashed = me.clone();
    hashed.meta.agent_session_hash = Some(ID_B.into());
    assert_eq!(recover_record(&hashed, &[], &fx.roots()), hashed);
    let mut shell = me;
    shell.meta.agent_kind = Some(AgentKind::Shell);
    assert_eq!(recover_record(&shell, &[], &fx.roots()), shell);
}

#[test]
fn team_plan_recovers_codex_and_reports_unresolved_members() {
    let fx = Fixture::new();
    write_rollout(
        &fx.root(),
        &at(ID_A, &fx.cwd, "2026-12-01T00:10:00.000Z", T0 + 20 * MIN),
    );
    let me = fx.me();
    let lost = codex_record("s9", "/nowhere", T0, T0 + 60 * MIN);
    let candidate = |record: &SessionRecord| ReviveCandidate {
        old_id: record.id.clone(),
        is_lead: false,
        name: record.name.clone(),
        record: record.clone(),
        remove_exited_entry: false,
    };
    let plan = TeamRevivePlan {
        revive: vec![candidate(&me), candidate(&lost)],
        skipped: Vec::new(),
    };
    let out = recover_missing_hashes(plan, &[me.clone(), lost.clone()], &fx.roots());
    assert_eq!(
        out.revive[0].record.meta.agent_session_hash.as_deref(),
        Some(ID_A)
    );
    assert_eq!(out.revive[1].record.meta.agent_session_hash, None);
    assert_eq!(
        ReviveSummary::from_plan(&out).fresh,
        vec!["s9-name".to_owned()]
    );
}

#[test]
fn roots_resolve_codex_home_and_claude_config_together() {
    let lookup = |key: &str| match key {
        "CODEX_HOME" => Some("/cx".to_owned()),
        "HOME" => Some("/h".to_owned()),
        _ => None,
    };
    assert_eq!(
        RecoveryRoots::from_lookup(lookup),
        RecoveryRoots {
            claude_projects: Some(PathBuf::from("/h/.claude/projects")),
            codex_sessions: Some(PathBuf::from("/cx/sessions")),
        }
    );
    assert_eq!(
        RecoveryRoots::from_lookup(|_| None),
        RecoveryRoots::default()
    );
}
