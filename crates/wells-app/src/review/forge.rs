use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForgeKind {
    GitHub,
    GitLab,
}

impl ForgeKind {
    #[must_use]
    pub const fn cli(self) -> &'static str {
        match self {
            Self::GitHub => "gh",
            Self::GitLab => "glab",
        }
    }

    #[must_use]
    pub const fn noun(self) -> &'static str {
        match self {
            Self::GitHub => "PR",
            Self::GitLab => "MR",
        }
    }

    #[must_use]
    pub const fn login_hint(self) -> &'static str {
        match self {
            Self::GitHub => "gh auth login",
            Self::GitLab => "glab auth login",
        }
    }
}

/// Host part of a git remote URL (`https://`, `ssh://`, or scp-like `user@host:path`).
#[must_use]
pub fn remote_host(url: &str) -> Option<String> {
    let url = url.trim();
    let authority = match url.split_once("://") {
        Some((_, rest)) => rest.split('/').next().unwrap_or(""),
        None if url.contains(':') && !url.starts_with('/') => url.split(':').next().unwrap_or(""),
        None => return None,
    };
    let host = authority.rsplit('@').next().unwrap_or("");
    let host = if host.starts_with('[') {
        host.split(']').next().unwrap_or("").trim_start_matches('[')
    } else {
        host.split(':').next().unwrap_or("")
    };
    let host = host.trim();
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

#[must_use]
pub fn classify_host(host: &str) -> Option<ForgeKind> {
    let host = host.to_ascii_lowercase();
    if host == "github.com" || host.ends_with(".github.com") {
        Some(ForgeKind::GitHub)
    } else if host.contains("gitlab") {
        Some(ForgeKind::GitLab)
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrState {
    Open,
    Draft,
    Merged,
    Closed,
}

impl PrState {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Draft => "draft",
            Self::Merged => "merged",
            Self::Closed => "closed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CiState {
    Passing,
    Failing,
    Pending,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CheckSummary {
    pub passed: usize,
    pub failed: usize,
    pub pending: usize,
    pub skipped: usize,
}

impl CheckSummary {
    #[must_use]
    pub const fn total(&self) -> usize {
        self.passed + self.failed + self.pending + self.skipped
    }

    #[must_use]
    pub const fn state(&self) -> CiState {
        if self.failed > 0 {
            CiState::Failing
        } else if self.pending > 0 {
            CiState::Pending
        } else if self.passed > 0 {
            CiState::Passing
        } else {
            CiState::None
        }
    }

    #[must_use]
    pub fn label(&self) -> String {
        let counted = self.passed + self.failed + self.pending;
        match self.state() {
            CiState::None => "no CI checks".to_owned(),
            CiState::Passing => format!("CI passing ({}/{counted})", self.passed),
            CiState::Failing => format!("CI failing ({} of {counted})", self.failed),
            CiState::Pending => format!("CI running ({} pending)", self.pending),
        }
    }

    fn record(&mut self, outcome: &str) {
        match outcome.to_ascii_lowercase().as_str() {
            "success" | "passed" | "neutral" => self.passed += 1,
            "failure" | "failed" | "error" | "timed_out" | "cancelled" | "canceled"
            | "action_required" | "startup_failure" => self.failed += 1,
            "skipped" | "stale" | "manual" => self.skipped += 1,
            _ => self.pending += 1,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequest {
    pub kind: ForgeKind,
    pub number: u64,
    pub title: String,
    pub state: PrState,
    pub url: String,
    pub checks: CheckSummary,
}

impl PullRequest {
    #[must_use]
    pub fn reference(&self) -> String {
        match self.kind {
            ForgeKind::GitHub => format!("PR #{}", self.number),
            ForgeKind::GitLab => format!("MR !{}", self.number),
        }
    }

    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "{} {} · {}",
            self.reference(),
            self.state.label(),
            self.checks.label()
        )
    }
}

fn str_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn gh_checks(rollup: Option<&Value>) -> CheckSummary {
    let mut checks = CheckSummary::default();
    for item in rollup.and_then(Value::as_array).into_iter().flatten() {
        let conclusion = str_field(item, "conclusion");
        let status = str_field(item, "status");
        let state = str_field(item, "state");
        if !state.is_empty() {
            checks.record(if state == "EXPECTED" {
                "pending"
            } else {
                state
            });
        } else if status.eq_ignore_ascii_case("completed") && !conclusion.is_empty() {
            checks.record(conclusion);
        } else {
            checks.record("pending");
        }
    }
    checks
}

/// Parses `gh pr view --json number,title,state,url,isDraft,statusCheckRollup`.
pub fn parse_gh_pr(raw: &str) -> Result<PullRequest, String> {
    let value: Value =
        serde_json::from_str(raw).map_err(|err| format!("unexpected gh output: {err}"))?;
    let number = value
        .get("number")
        .and_then(Value::as_u64)
        .ok_or("gh output has no pull request number")?;
    let draft = value.get("isDraft").and_then(Value::as_bool) == Some(true);
    let state = match str_field(&value, "state").to_ascii_uppercase().as_str() {
        "MERGED" => PrState::Merged,
        "CLOSED" => PrState::Closed,
        _ if draft => PrState::Draft,
        _ => PrState::Open,
    };
    Ok(PullRequest {
        kind: ForgeKind::GitHub,
        number,
        title: str_field(&value, "title").to_owned(),
        state,
        url: str_field(&value, "url").to_owned(),
        checks: gh_checks(value.get("statusCheckRollup")),
    })
}

/// Parses `glab mr view --output json`.
pub fn parse_glab_mr(raw: &str) -> Result<PullRequest, String> {
    let value: Value =
        serde_json::from_str(raw).map_err(|err| format!("unexpected glab output: {err}"))?;
    let number = value
        .get("iid")
        .and_then(Value::as_u64)
        .ok_or("glab output has no merge request iid")?;
    let draft = ["draft", "work_in_progress"]
        .iter()
        .any(|key| value.get(*key).and_then(Value::as_bool) == Some(true));
    let state = match str_field(&value, "state").to_ascii_lowercase().as_str() {
        "merged" => PrState::Merged,
        "closed" | "locked" => PrState::Closed,
        _ if draft => PrState::Draft,
        _ => PrState::Open,
    };
    let mut checks = CheckSummary::default();
    let pipeline = ["head_pipeline", "pipeline"]
        .iter()
        .find_map(|key| value.get(*key).filter(|p| p.is_object()));
    if let Some(pipeline) = pipeline {
        checks.record(str_field(pipeline, "status"));
    }
    Ok(PullRequest {
        kind: ForgeKind::GitLab,
        number,
        title: str_field(&value, "title").to_owned(),
        state,
        url: str_field(&value, "web_url").to_owned(),
        checks,
    })
}
