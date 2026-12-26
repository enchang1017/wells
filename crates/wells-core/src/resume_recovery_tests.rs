use std::collections::BTreeMap;

use wells_protocol::{
    AgentKind, AgentState, AgentStatus, ProcessState, SessionId, SessionInfo, SessionMeta,
};

use super::*;
use crate::persist::AuditEntry;
use crate::team_revive::{ReviveCandidate, ReviveSummary};

const CWD: &str = "/work/app";
const ID_A: &str = "aaaaaaaa-1111-4111-8111-111111111111";
const ID_B: &str = "bbbbbbbb-2222-4222-8222-222222222222";
const ID_C: &str = "cccccccc-3333-4333-8333-333333333333";

fn info(id: &str, cwd: &str, created: u64) -> SessionInfo {
    SessionInfo {
        id: SessionId::new(id),
        address: None,
        name: Some(format!("{id}-name")),
        labels: BTreeMap::new(),
        command: vec!["claude".into()],
        cwd: cwd.into(),
        cols: 80,
        rows: 24,
        created_at_ms: created,
        process: ProcessState::Running { pid: 10 },
        status: AgentStatus {
            state: AgentState::Idle,
            app: None,
            message: None,
            updated_at_ms: created,
            attention: None,
        },
        meta: SessionMeta::default(),
    }
}

fn exited_at(ms: u64) -> ProcessState {
    ProcessState::Exited {
        exit_code: None,
        signal: Some("SIGHUP".into()),
        exited_at_ms: ms,
    }
}

fn rec(id: &str, cwd: &str, start: u64, end: u64) -> SessionRecord {
    let mut record = SessionRecord::from_spawn(&info(id, cwd, start), start);
    record.created_at_ms = start;
    record.process = exited_at(end);
    record.meta.agent_kind = Some(AgentKind::Claude);
    record
}

fn hashed(mut record: SessionRecord, hash: &str) -> SessionRecord {
    record.meta.agent_session_hash = Some(hash.into());
    record
}

fn span(id: &str, cwd: Option<&str>, start: u64, end: u64) -> TranscriptSpan {
    TranscriptSpan {
        session_id: id.into(),
        cwd: cwd.map(str::to_owned),
        start_ms: start,
        end_ms: end,
    }
}

#[test]
fn single_overlapping_transcript_is_found() {
    let me = rec("s1", CWD, 1_000_000, 2_000_000);
    let spans = [span(ID_A, Some(CWD), 1_100_000, 1_900_000)];
    assert_eq!(
        pick_transcript(&me, std::slice::from_ref(&me), &spans),
        Recovery::Found(ID_A.into())
    );
}

#[test]
fn no_transcripts_is_not_found() {
    let me = rec("s1", CWD, 1_000_000, 2_000_000);
    assert_eq!(pick_transcript(&me, &[], &[]), Recovery::NotFound);
}

#[test]
fn transcript_outside_lifetime_is_ignored() {
    let me = rec("s1", CWD, 1_000_000, 2_000_000);
    let spans = [
        span(ID_A, Some(CWD), 100_000, 900_000),
        span(ID_B, Some(CWD), 2_100_000, 2_200_000),
    ];
    assert_eq!(pick_transcript(&me, &[], &spans), Recovery::NotFound);
}

#[test]
fn transcript_resumed_from_before_the_session_still_overlaps() {
    let me = rec("s1", CWD, 1_000_000, 2_000_000);
    let spans = [span(ID_A, Some(CWD), 100_000, 1_500_000)];
    assert_eq!(
        pick_transcript(&me, &[], &spans),
        Recovery::Found(ID_A.into())
    );
}

#[test]
fn slack_tolerates_small_clock_offsets() {
    let me = rec("s1", CWD, 1_000_000, 2_000_000);
    let spans = [span(ID_A, Some(CWD), 2_003_000, 2_004_000)];
    assert_eq!(
        pick_transcript(&me, &[], &spans),
        Recovery::Found(ID_A.into())
    );
    let late = [span(ID_A, Some(CWD), 2_010_000, 2_020_000)];
    assert_eq!(pick_transcript(&me, &[], &late), Recovery::NotFound);
}

#[test]
fn other_cwd_is_ignored_but_missing_cwd_counts() {
    let me = rec("s1", CWD, 1_000_000, 2_000_000);
    let other = [span(ID_A, Some("/work/app-other"), 1_100_000, 1_200_000)];
    assert_eq!(pick_transcript(&me, &[], &other), Recovery::NotFound);
    let unknown = [span(ID_A, None, 1_100_000, 1_200_000)];
    assert_eq!(
        pick_transcript(&me, &[], &unknown),
        Recovery::Found(ID_A.into())
    );
}

#[test]
fn trailing_slash_in_cwd_matches() {
    let me = rec("s1", "/work/app/", 1_000_000, 2_000_000);
    let spans = [span(ID_A, Some(CWD), 1_100_000, 1_200_000)];
    assert_eq!(
        pick_transcript(&me, &[], &spans),
        Recovery::Found(ID_A.into())
    );
}

#[test]
fn invalid_transcript_ids_are_ignored() {
    let me = rec("s1", CWD, 1_000_000, 2_000_000);
    let spans = [
        span("null", Some(CWD), 1_100_000, 1_200_000),
        span("ab", Some(CWD), 1_100_000, 1_200_000),
        span("has space id", Some(CWD), 1_100_000, 1_200_000),
    ];
    assert_eq!(pick_transcript(&me, &[], &spans), Recovery::NotFound);
}

#[test]
fn concurrent_transcripts_are_ambiguous() {
    let me = rec("s1", CWD, 1_000_000, 2_000_000);
    let spans = [
        span(ID_A, Some(CWD), 1_100_000, 1_800_000),
        span(ID_B, Some(CWD), 1_200_000, 1_300_000),
    ];
    assert_eq!(pick_transcript(&me, &[], &spans), Recovery::Ambiguous);
}

#[test]
fn sequential_transcripts_pick_the_latest() {
    let me = rec("s1", CWD, 1_000_000, 2_000_000);
    let spans = [
        span(ID_B, Some(CWD), 1_500_000, 1_900_000),
        span(ID_A, Some(CWD), 1_100_000, 1_400_000),
        span(ID_C, Some(CWD), 1_400_000, 1_450_000),
    ];
    assert_eq!(
        pick_transcript(&me, &[], &spans),
        Recovery::Found(ID_B.into())
    );
}

#[test]
fn transcript_claimed_by_another_record_is_skipped() {
    let me = rec("s1", CWD, 1_000_000, 2_000_000);
    let owner = hashed(rec("s2", CWD, 1_000_000, 2_000_000), ID_A);
    let spans = [
        span(ID_A, Some(CWD), 1_100_000, 1_900_000),
        span(ID_B, Some(CWD), 1_200_000, 1_800_000),
    ];
    let records = [me.clone(), owner];
    assert_eq!(
        pick_transcript(&me, &records, &spans),
        Recovery::Found(ID_B.into())
    );
}

#[test]
fn own_stale_hash_does_not_claim() {
    let me = rec("s1", CWD, 1_000_000, 2_000_000);
    let spans = [span(ID_A, Some(CWD), 1_100_000, 1_900_000)];
    let records = [hashed(me.clone(), ID_A)];
    assert_eq!(
        pick_transcript(&me, &records, &spans),
        Recovery::Found(ID_A.into())
    );
}

#[test]
fn overlapping_unhashed_record_in_same_cwd_is_ambiguous() {
    let me = rec("s1", CWD, 1_000_000, 2_000_000);
    let rival = rec("s2", CWD, 1_500_000, 2_500_000);
    let spans = [span(ID_A, Some(CWD), 1_600_000, 1_900_000)];
    let records = [me.clone(), rival];
    assert_eq!(pick_transcript(&me, &records, &spans), Recovery::Ambiguous);
}

#[test]
fn rival_that_cannot_claim_the_transcript_is_ignored() {
    let me = rec("s1", CWD, 1_000_000, 2_000_000);
    let earlier = rec("s0", CWD, 100_000, 900_000);
    let other_dir = rec("s2", "/elsewhere", 1_000_000, 2_000_000);
    let mut codex = rec("s3", CWD, 1_000_000, 2_000_000);
    codex.meta.agent_kind = Some(AgentKind::Codex);
    let rival_with_hash = hashed(rec("s4", CWD, 1_000_000, 2_000_000), ID_C);
    let spans = [span(ID_A, Some(CWD), 1_100_000, 1_900_000)];
    let records = [me.clone(), earlier, other_dir, codex, rival_with_hash];
    assert_eq!(
        pick_transcript(&me, &records, &spans),
        Recovery::Found(ID_A.into())
    );
}

#[test]
fn lifetime_prefers_exit_then_lost_then_last_event() {
    let exited = rec("s1", CWD, 1_000, 9_000);
    assert_eq!(
        session_lifetime(&exited),
        Lifetime {
            start_ms: 1_000,
            end_ms: 9_000
        }
    );
    let mut lost = rec("s2", CWD, 1_000, 0);
    lost.process = ProcessState::Running { pid: 1 };
    lost.events.push(AuditEntry {
        timestamp_ms: 7_000,
        kind: AuditKind::Lost {
            reason: "gone".into(),
        },
    });
    lost.events.push(AuditEntry {
        timestamp_ms: 8_000,
        kind: AuditKind::Removed,
    });
    assert_eq!(session_lifetime(&lost).end_ms, 7_000);
    let mut quiet = rec("s3", CWD, 1_000, 0);
    quiet.process = ProcessState::Running { pid: 1 };
    quiet.events.push(AuditEntry {
        timestamp_ms: 4_000,
        kind: AuditKind::Removed,
    });
    assert_eq!(session_lifetime(&quiet).end_ms, 4_000);
}

#[test]
fn lifetime_never_ends_before_it_starts() {
    let odd = rec("s1", CWD, 5_000, 1_000);
    assert_eq!(session_lifetime(&odd).end_ms, 5_000);
}

#[test]
fn encodes_project_dir_like_claude() {
    assert_eq!(
        encode_claude_project("/Users/me/my.app/src_x"),
        "-Users-me-my-app-src-x"
    );
}

#[test]
fn projects_root_respects_claude_config_dir() {
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |key: &str| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_owned())
        }
    };
    assert_eq!(
        claude_projects_root(env(&[("CLAUDE_CONFIG_DIR", "/cfg"), ("HOME", "/h")])),
        Some(PathBuf::from("/cfg/projects"))
    );
    assert_eq!(
        claude_projects_root(env(&[("CLAUDE_CONFIG_DIR", " "), ("HOME", "/h")])),
        Some(PathBuf::from("/h/.claude/projects"))
    );
    assert_eq!(claude_projects_root(env(&[])), None);
}

#[test]
fn needs_recovery_only_for_unhashed_claude_and_codex() {
    let me = rec("s1", CWD, 1, 2);
    assert!(needs_recovery(&me));
    assert!(!needs_recovery(&hashed(me.clone(), ID_A)));
    let mut codex = me.clone();
    codex.meta.agent_kind = Some(AgentKind::Codex);
    assert!(needs_recovery(&codex));
    assert!(!needs_recovery(&hashed(codex, ID_A)));
    let mut shell = me;
    shell.meta.agent_kind = Some(AgentKind::Shell);
    assert!(!needs_recovery(&shell));
}

fn claude_only(root: &Path) -> RecoveryRoots {
    RecoveryRoots {
        claude_projects: Some(root.to_path_buf()),
        codex_sessions: None,
    }
}

fn write_transcript(root: &Path, cwd: &str, id: &str, day_clock: &[&str]) {
    let dir = root.join(encode_claude_project(cwd));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let body: String = day_clock
        .iter()
        .map(|ts| {
            format!(
                "{{\"type\":\"user\",\"sessionId\":\"{id}\",\"cwd\":\"{cwd}\",\"timestamp\":\"{ts}\",\"message\":{{\"role\":\"user\",\"content\":\"hi\"}}}}\n"
            )
        })
        .collect();
    std::fs::write(dir.join(format!("{id}.jsonl")), body).expect("write");
}

fn candidate(record: SessionRecord) -> ReviveCandidate {
    ReviveCandidate {
        old_id: record.id.clone(),
        is_lead: false,
        name: record.name.clone(),
        record,
        remove_exited_entry: false,
    }
}

const T0: u64 = 1_796_083_200_000;

#[test]
fn recover_missing_hashes_reads_the_project_dir() {
    let sandbox = wells_test_harness::TestSandbox::new().expect("sandbox");
    let root = sandbox.root_dir().join("projects");
    let cwd = sandbox
        .root_dir()
        .join("repo")
        .to_string_lossy()
        .into_owned();
    write_transcript(
        &root,
        &cwd,
        ID_A,
        &["2026-12-01T00:10:00.000Z", "2026-12-01T00:20:00.000Z"],
    );
    let me = rec("s1", &cwd, T0, T0 + 3_600_000);
    let codex = {
        let mut r = rec("s2", &cwd, T0, T0 + 3_600_000);
        r.meta.agent_kind = Some(AgentKind::Codex);
        r
    };
    let plan = TeamRevivePlan {
        revive: vec![candidate(me.clone()), candidate(codex.clone())],
        skipped: Vec::new(),
    };
    let records = [me, codex];
    let out = recover_missing_hashes(plan, &records, &claude_only(&root));
    assert_eq!(
        out.revive[0].record.meta.agent_session_hash.as_deref(),
        Some(ID_A)
    );
    assert_eq!(out.revive[1].record.meta.agent_session_hash, None);
    let summary = ReviveSummary::from_plan(&out);
    assert_eq!(summary.fresh, vec!["s2-name".to_owned()]);
}

#[test]
fn recover_missing_hashes_without_root_or_dir_keeps_plan() {
    let me = rec("s1", "/nope/never", T0, T0 + 1_000);
    let plan = TeamRevivePlan {
        revive: vec![candidate(me.clone())],
        skipped: Vec::new(),
    };
    assert_eq!(
        recover_missing_hashes(plan.clone(), &[], &RecoveryRoots::default()),
        plan
    );
    let sandbox = wells_test_harness::TestSandbox::new().expect("sandbox");
    let out = recover_missing_hashes(plan.clone(), &[], &claude_only(sandbox.root_dir()));
    assert_eq!(out, plan);
    assert!(
        ReviveSummary::from_plan(&out)
            .banner("Crew")
            .contains("s1-name: no saved conversation, started fresh")
    );
}

#[test]
fn starts_fresh_only_for_resumable_agents_without_hash() {
    let registry = AgentRegistry::builtin();
    let me = rec("s1", CWD, 1, 2);
    assert!(starts_fresh(&me, &registry));
    assert!(!starts_fresh(&hashed(me.clone(), ID_A), &registry));
    let mut shell = me;
    shell.meta.agent_kind = Some(AgentKind::Shell);
    assert!(!starts_fresh(&shell, &registry));
}

#[test]
fn transcripts_under_the_real_path_of_a_symlinked_cwd_are_found() {
    let sandbox = wells_test_harness::TestSandbox::new().expect("sandbox");
    let root = sandbox.root_dir().join("projects");
    let real = sandbox.root_dir().join("real-repo");
    std::fs::create_dir_all(&real).expect("real");
    let link = sandbox.root_dir().join("link-repo");
    std::os::unix::fs::symlink(&real, &link).expect("symlink");
    let real_cwd = std::fs::canonicalize(&real)
        .expect("canonical")
        .to_string_lossy()
        .into_owned();
    write_transcript(&root, &real_cwd, ID_A, &["2026-12-01T00:10:00.000Z"]);
    let me = rec("s1", &link.to_string_lossy(), T0, T0 + 3_600_000);
    let spans = claude_transcripts(&root, &me);
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].cwd.as_deref(), Some(me.cwd.as_str()));
    assert_eq!(
        recover_claude_hash(&me, std::slice::from_ref(&me), &root),
        Recovery::Found(ID_A.into())
    );
}
