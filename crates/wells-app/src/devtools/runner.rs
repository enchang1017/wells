//! Bounded, cancellable runner for the read-only tools: allowlist first, then the login `PATH`,
//! a deadline, an output cap and a process-group kill on cancel or timeout (F56 runner).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use super::SourceStatus;
use super::policy::{Tool, check_argv};
use crate::launch::find_executable;
use crate::review::{CancelToken, OpError, run_cancellable_capped};

pub const TOOL_TIMEOUT: Duration = Duration::from_secs(10);
pub const KUBE_REQUEST_TIMEOUT_SECS: u32 = 8;
pub const TOOL_MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevToolsEnv {
    pub search_path: String,
    pub home: Option<PathBuf>,
    pub kubeconfig: Option<String>,
    pub timeout: Duration,
    pub max_bytes: usize,
}

impl DevToolsEnv {
    #[must_use]
    pub fn from_process(search_path: &str) -> Self {
        Self {
            search_path: search_path.to_owned(),
            home: std::env::var_os("HOME")
                .filter(|h| !h.is_empty())
                .map(PathBuf::from),
            kubeconfig: std::env::var("KUBECONFIG")
                .ok()
                .filter(|k| !k.trim().is_empty()),
            timeout: TOOL_TIMEOUT,
            max_bytes: TOOL_MAX_BYTES,
        }
    }

    #[must_use]
    pub fn locate(&self, tool: Tool) -> Option<PathBuf> {
        find_executable(&self.search_path, tool.binary())
    }

    #[must_use]
    pub fn locate_named(&self, name: &str) -> Option<PathBuf> {
        find_executable(&self.search_path, name)
    }

    #[must_use]
    pub fn kubeconfig_paths(&self) -> Vec<PathBuf> {
        kubeconfig_paths(self.kubeconfig.as_deref(), self.home.as_deref())
    }

    #[must_use]
    pub fn has_kubeconfig(&self) -> bool {
        self.kubeconfig_paths().iter().any(|p| p.is_file())
    }

    fn command(&self, program: &Path, argv: &[String]) -> Command {
        let mut command = Command::new(program);
        command
            .args(argv)
            .env("PATH", &self.search_path)
            .env("LC_ALL", "C")
            .env("NO_COLOR", "1")
            .env("DOCKER_CLI_HINTS", "false")
            .env("KUBECTL_INTERACTIVE_DELETE", "false")
            .env_remove("KUBECTL_EXTERNAL_DIFF");
        if let Some(home) = &self.home {
            command.env("HOME", home);
        }
        match &self.kubeconfig {
            Some(kubeconfig) => command.env("KUBECONFIG", kubeconfig),
            None => command.env_remove("KUBECONFIG"),
        };
        command
    }
}

#[must_use]
pub fn kubeconfig_paths(kubeconfig: Option<&str>, home: Option<&Path>) -> Vec<PathBuf> {
    match kubeconfig.filter(|k| !k.trim().is_empty()) {
        Some(list) => std::env::split_paths(list)
            .filter(|p| !p.as_os_str().is_empty())
            .collect(),
        None => home
            .map(|h| vec![h.join(".kube").join("config")])
            .unwrap_or_default(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolFailure {
    Refused(String),
    NotInstalled,
    TimedOut(Duration),
    Cancelled,
    TooLarge,
    Exited { code: Option<i32>, stderr: String },
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutput {
    pub stdout: String,
    pub stderr: String,
    pub code: Option<i32>,
}

/// Runs one allowlisted command. Blocking: call it off the UI thread.
pub fn run_tool(
    env: &DevToolsEnv,
    tool: Tool,
    argv: &[String],
    cancel: &CancelToken,
) -> Result<ToolOutput, ToolFailure> {
    check_argv(tool, argv).map_err(ToolFailure::Refused)?;
    if cancel.is_cancelled() {
        return Err(ToolFailure::Cancelled);
    }
    let program = env.locate(tool).ok_or(ToolFailure::NotInstalled)?;
    let command = env.command(&program, argv);
    let out = run_cancellable_capped(command, None, env.timeout, cancel, env.max_bytes).map_err(
        |err| match err {
            OpError::NotFound => ToolFailure::NotInstalled,
            OpError::TimedOut(after) => ToolFailure::TimedOut(after),
            OpError::Cancelled => ToolFailure::Cancelled,
            OpError::Failed(message) => ToolFailure::Failed(message),
        },
    )?;
    if out.truncated {
        return Err(ToolFailure::TooLarge);
    }
    let output = ToolOutput {
        stdout: out.stdout,
        stderr: out.stderr,
        code: out.code,
    };
    if out.success {
        Ok(output)
    } else {
        Err(ToolFailure::Exited {
            code: output.code,
            stderr: output.stderr,
        })
    }
}

fn first_line(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("no error output");
    super::redact::redact_text(&line.chars().take(300).collect::<String>())
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    let lower = haystack.to_ascii_lowercase();
    needles.iter().any(|n| lower.contains(n))
}

/// Maps a kubectl failure to one of the grey states the panel shows.
#[must_use]
pub fn kube_status(failure: &ToolFailure) -> SourceStatus {
    match failure {
        ToolFailure::Exited { stderr, .. } => {
            let line = first_line(stderr);
            if contains_any(stderr, &["forbidden", "unauthorized", "must be logged in"]) {
                SourceStatus::Denied(line)
            } else if contains_any(
                stderr,
                &[
                    "no configuration has been provided",
                    "current-context is not set",
                    "was not found for specified context",
                    "invalid configuration",
                    "does not exist",
                ],
            ) {
                SourceStatus::NoConfig(line)
            } else if contains_any(
                stderr,
                &[
                    "unable to connect",
                    "connection refused",
                    "i/o timeout",
                    "no such host",
                    "deadline exceeded",
                    "handshake timeout",
                    "was refused",
                    "timeout",
                ],
            ) {
                SourceStatus::Unreachable(line)
            } else {
                SourceStatus::Failed(line)
            }
        }
        other => common_status(other, "kubectl"),
    }
}

/// Maps a docker failure to a grey state.
#[must_use]
pub fn docker_status(failure: &ToolFailure) -> SourceStatus {
    match failure {
        ToolFailure::Exited { stderr, .. } => {
            let line = first_line(stderr);
            if contains_any(stderr, &["permission denied"]) {
                SourceStatus::Denied(line)
            } else if contains_any(
                stderr,
                &[
                    "cannot connect to the docker daemon",
                    "is the docker daemon running",
                ],
            ) {
                SourceStatus::Unreachable(line)
            } else {
                SourceStatus::Failed(line)
            }
        }
        other => common_status(other, "docker"),
    }
}

/// Grey state for local tools (`lsof`, `ps`, …).
#[must_use]
pub fn local_status(failure: &ToolFailure, name: &str) -> SourceStatus {
    match failure {
        ToolFailure::Exited { stderr, code } => SourceStatus::Failed(format!(
            "{name} exited with {}: {}",
            code.map_or_else(|| "a signal".to_owned(), |c| c.to_string()),
            first_line(stderr)
        )),
        other => common_status(other, name),
    }
}

fn common_status(failure: &ToolFailure, name: &str) -> SourceStatus {
    match failure {
        ToolFailure::NotInstalled => SourceStatus::NoTool(name.to_owned()),
        ToolFailure::TimedOut(after) => SourceStatus::Unreachable(format!(
            "{name} did not answer within {}s",
            after.as_secs().max(1)
        )),
        ToolFailure::Cancelled => SourceStatus::Cancelled,
        ToolFailure::TooLarge => SourceStatus::Failed(format!(
            "{name} output is larger than {} MiB",
            TOOL_MAX_BYTES / (1024 * 1024)
        )),
        ToolFailure::Refused(why) => SourceStatus::Failed(format!("refused: {why}")),
        ToolFailure::Failed(message) => SourceStatus::Failed(message.clone()),
        ToolFailure::Exited { stderr, .. } => SourceStatus::Failed(first_line(stderr)),
    }
}
