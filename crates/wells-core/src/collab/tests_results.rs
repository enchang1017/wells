use std::fs;
use std::os::unix::fs::symlink;

use wells_protocol::SessionId;
use wells_protocol::collab::{ResultStatus, TestStatus};

use super::*;
use crate::osc_recovery::sha256_hex;
use crate::statefile::test_support::TempDir;

fn params() -> CollabResultSubmitParams {
    CollabResultSubmitParams {
        session_id: SessionId::new("s1"),
        status: ResultStatus::Done,
        summary: "finished".to_owned(),
        branch: None,
        commit: None,
        tests: Vec::new(),
        artifacts: Vec::new(),
        blockers: Vec::new(),
    }
}

fn code(cwd: &Path, params: CollabResultSubmitParams) -> i32 {
    build_result("k-1", cwd, params, 1).map_or_else(|err| err.code, |_| 0)
}

fn task_dir(label: &str) -> (TempDir, PathBuf) {
    let dir = TempDir::new(label);
    let task = dir.path().join("task");
    fs::create_dir_all(task.join("docs")).expect("task");
    fs::write(task.join("docs/r.md"), b"report").expect("report");
    fs::write(dir.path().join("secret"), b"x").expect("secret");
    symlink(dir.path().join("secret"), task.join("link")).expect("symlink");
    (dir, task)
}

#[test]
fn summary_limits_count_characters() {
    let (_dir, task) = task_dir("collab-summary");
    let max = limits::SUMMARY_MAX_CHARS;
    for (summary, expected) in [
        ("字".repeat(max), 0),
        ("字".repeat(max + 1), collab_error::INVALID_RESULT),
        (" \n".to_owned(), collab_error::INVALID_RESULT),
    ] {
        assert_eq!(
            code(
                &task,
                CollabResultSubmitParams {
                    summary,
                    ..params()
                }
            ),
            expected
        );
    }
}

#[test]
fn commits_must_be_seven_to_forty_hex_digits() {
    let (_dir, task) = task_dir("collab-commit");
    let submit = |commit: &str| {
        code(
            &task,
            CollabResultSubmitParams {
                commit: Some(commit.to_owned()),
                ..params()
            },
        )
    };
    for good in ["1a2b3c4", "ABCDEF0", &"a".repeat(40)] {
        assert_eq!(submit(good), 0, "{good}");
    }
    for bad in [
        "",
        "1a2b3c",
        "1a2b3cg",
        "HEAD~1 a",
        "--help00",
        &"a".repeat(41),
    ] {
        assert_eq!(submit(bad), collab_error::INVALID_RESULT, "{bad}");
    }
}

#[test]
fn branches_cannot_look_like_options_or_contain_spaces() {
    let (_dir, task) = task_dir("collab-branch");
    let submit = |branch: &str| {
        code(
            &task,
            CollabResultSubmitParams {
                branch: Some(branch.to_owned()),
                ..params()
            },
        )
    };
    assert_eq!(submit("feat/x"), 0);
    for bad in ["", "--upload-pack=x", "a b", "a\nb", &"b".repeat(256)] {
        assert_eq!(submit(bad), collab_error::INVALID_RESULT, "{bad:?}");
    }
}

#[test]
fn evidence_records_path_size_and_hash_inside_the_task() {
    let (_dir, task) = task_dir("collab-evidence");
    let canonical = task.canonicalize().expect("canonical").join("docs/r.md");
    let canonical = canonical.to_string_lossy().into_owned();
    for raw in ["docs/r.md".to_owned(), canonical.clone()] {
        let submitted = CollabResultSubmitParams {
            artifacts: vec![raw.clone()],
            tests: vec![TestEvidence {
                command: "cargo test".to_owned(),
                status: TestStatus::Pass,
                log_path: Some(raw),
            }],
            ..params()
        };
        let result = build_result("k-1", &task, submitted, 7).expect("result");
        assert_eq!(
            result.artifacts,
            vec![ArtifactRef {
                path: canonical.clone(),
                size: 6,
                sha256: sha256_hex(b"report")
            }]
        );
        assert_eq!(
            result.tests[0].log_path.as_deref(),
            Some(canonical.as_str())
        );
        assert!(result.self_reported);
        assert_eq!(
            (result.task_id.as_str(), result.submitted_at_ms),
            ("k-1", 7)
        );
    }
}

#[test]
fn escapes_are_refused_for_artifacts_and_logs() {
    let (dir, task) = task_dir("collab-escape");
    let outside = dir.path().join("secret").to_string_lossy().into_owned();
    for raw in ["../secret", "link", outside.as_str()] {
        let artifact = CollabResultSubmitParams {
            artifacts: vec![raw.to_owned()],
            ..params()
        };
        assert_eq!(code(&task, artifact), collab_error::OUTSIDE_ROOTS, "{raw}");
        let log = CollabResultSubmitParams {
            tests: vec![TestEvidence {
                command: "t".to_owned(),
                status: TestStatus::Fail,
                log_path: Some(raw.to_owned()),
            }],
            ..params()
        };
        assert_eq!(code(&task, log), collab_error::OUTSIDE_ROOTS, "{raw}");
    }
}

#[test]
fn directories_and_missing_files_are_invalid() {
    let (_dir, task) = task_dir("collab-notfile");
    for raw in ["docs", "missing"] {
        let submitted = CollabResultSubmitParams {
            artifacts: vec![raw.to_owned()],
            ..params()
        };
        assert_eq!(
            code(&task, submitted),
            collab_error::INVALID_RESULT,
            "{raw}"
        );
    }
}

#[test]
fn list_sizes_and_blocker_lengths_are_bounded() {
    let (_dir, task) = task_dir("collab-bounds");
    let blockers = |count: usize, chars: usize| CollabResultSubmitParams {
        blockers: vec!["b".repeat(chars); count],
        ..params()
    };
    let artifacts = |count: usize| CollabResultSubmitParams {
        artifacts: vec!["docs/r.md".to_owned(); count],
        ..params()
    };
    let max_blockers = limits::BLOCKERS_MAX;
    let max_chars = limits::BLOCKER_MAX_CHARS;
    assert_eq!(code(&task, blockers(max_blockers, max_chars)), 0);
    assert_eq!(code(&task, artifacts(limits::ARTIFACTS_MAX)), 0);
    for bad in [
        blockers(max_blockers + 1, 1),
        blockers(1, max_chars + 1),
        blockers(1, 0),
        artifacts(limits::ARTIFACTS_MAX + 1),
    ] {
        assert_eq!(code(&task, bad), collab_error::INVALID_RESULT);
    }
}
