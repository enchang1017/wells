use std::path::{Path, PathBuf};

use wells_protocol::JsonRpcError;
use wells_protocol::collab::{
    ArtifactRef, CollabResultSubmitParams, TaskResult, TestEvidence, collab_error, limits,
};

use crate::files::hash_file_sha256;

pub const TEST_COMMAND_MAX_CHARS: usize = 500;
pub const BRANCH_MAX_CHARS: usize = 255;

fn invalid(message: impl Into<String>) -> JsonRpcError {
    JsonRpcError::new(collab_error::INVALID_RESULT, message)
}

pub fn build_result(
    task_id: &str,
    task_cwd: &Path,
    params: CollabResultSubmitParams,
    now_ms: u64,
) -> Result<TaskResult, JsonRpcError> {
    require_text("summary", &params.summary, limits::SUMMARY_MAX_CHARS)?;
    if let Some(branch) = &params.branch {
        validate_branch(branch)?;
    }
    if let Some(commit) = &params.commit {
        validate_commit(commit)?;
    }
    require_count("tests", params.tests.len(), limits::TESTS_MAX)?;
    require_count("artifacts", params.artifacts.len(), limits::ARTIFACTS_MAX)?;
    require_count("blockers", params.blockers.len(), limits::BLOCKERS_MAX)?;
    for blocker in &params.blockers {
        require_text("blocker", blocker, limits::BLOCKER_MAX_CHARS)?;
    }
    let tests = params
        .tests
        .into_iter()
        .map(|test| resolve_test(task_cwd, test))
        .collect::<Result<Vec<_>, _>>()?;
    let artifacts = params
        .artifacts
        .iter()
        .map(|raw| artifact(task_cwd, Path::new(raw)))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(TaskResult {
        task_id: task_id.to_owned(),
        status: params.status,
        summary: params.summary,
        branch: params.branch,
        commit: params.commit,
        tests,
        artifacts,
        blockers: params.blockers,
        submitted_at_ms: now_ms,
        self_reported: true,
    })
}

fn require_text(field: &str, value: &str, max_chars: usize) -> Result<(), JsonRpcError> {
    if value.trim().is_empty() {
        return Err(invalid(format!("{field} must not be empty")));
    }
    let chars = value.chars().count();
    if chars > max_chars {
        return Err(invalid(format!(
            "{field} is {chars} characters; the limit is {max_chars}"
        )));
    }
    Ok(())
}

fn require_count(field: &str, count: usize, max: usize) -> Result<(), JsonRpcError> {
    if count > max {
        return Err(invalid(format!(
            "{count} {field} submitted; the limit is {max}"
        )));
    }
    Ok(())
}

fn validate_branch(branch: &str) -> Result<(), JsonRpcError> {
    require_text("branch", branch, BRANCH_MAX_CHARS)?;
    let malformed =
        branch.starts_with('-') || branch.chars().any(|c| c.is_whitespace() || c.is_control());
    if malformed {
        return Err(invalid(format!("branch {branch:?} is not a branch name")));
    }
    Ok(())
}

fn validate_commit(commit: &str) -> Result<(), JsonRpcError> {
    let valid = (7..=40).contains(&commit.len()) && commit.bytes().all(|b| b.is_ascii_hexdigit());
    if valid {
        Ok(())
    } else {
        Err(invalid(format!(
            "commit {commit:?} must be 7 to 40 hexadecimal digits"
        )))
    }
}

fn resolve_test(task_cwd: &Path, test: TestEvidence) -> Result<TestEvidence, JsonRpcError> {
    require_text("test command", &test.command, TEST_COMMAND_MAX_CHARS)?;
    let log_path = test
        .log_path
        .as_deref()
        .map(|raw| task_file(task_cwd, Path::new(raw)))
        .transpose()?
        .map(|path| path.to_string_lossy().into_owned());
    Ok(TestEvidence { log_path, ..test })
}

fn artifact(task_cwd: &Path, raw: &Path) -> Result<ArtifactRef, JsonRpcError> {
    let path = task_file(task_cwd, raw)?;
    let (sha256, size) = hash_file_sha256(&path)
        .map_err(|err| invalid(format!("cannot read {}: {err}", raw.display())))?;
    Ok(ArtifactRef {
        path: path.to_string_lossy().into_owned(),
        size,
        sha256,
    })
}

fn task_file(task_cwd: &Path, raw: &Path) -> Result<PathBuf, JsonRpcError> {
    let base = task_cwd
        .canonicalize()
        .map_err(|err| invalid(format!("cannot resolve {}: {err}", task_cwd.display())))?;
    let path = base
        .join(raw)
        .canonicalize()
        .map_err(|err| invalid(format!("cannot resolve {}: {err}", raw.display())))?;
    if !path.starts_with(&base) {
        return Err(JsonRpcError::new(
            collab_error::OUTSIDE_ROOTS,
            format!("{} is outside the task directory", raw.display()),
        ));
    }
    if !path.is_file() {
        return Err(invalid(format!("{} is not a regular file", raw.display())));
    }
    Ok(path)
}

#[cfg(test)]
#[path = "tests_results.rs"]
mod tests;
