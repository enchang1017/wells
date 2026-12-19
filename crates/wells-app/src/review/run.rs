use std::path::PathBuf;
use std::process::{Command, ExitStatus, Stdio};
use std::time::Duration;

use crate::launch::find_executable;
use crate::panels::git_changes::{
    READER_GRACE, STDERR_MAX_BYTES, Waited, spawn_reader, wait_with_deadline,
};

pub const GIT_STEP_TIMEOUT: Duration = Duration::from_secs(5);
pub const FORGE_TIMEOUT: Duration = Duration::from_secs(10);
pub const OP_TIMEOUT: Duration = Duration::from_secs(60);
pub const COMMIT_TIMEOUT: Duration = Duration::from_secs(15 * 60);
pub const NETWORK_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const GIT_REPO_ENV: [&str; 6] = [
    "GIT_DIR",
    "GIT_INDEX_FILE",
    "GIT_WORK_TREE",
    "GIT_PREFIX",
    "GIT_OBJECT_DIRECTORY",
    "GIT_COMMON_DIR",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewOptions {
    pub git: PathBuf,
    pub search_path: String,
    pub env: Vec<(String, String)>,
    pub git_timeout: Duration,
    pub forge_timeout: Duration,
    pub op_timeout: Duration,
    pub commit_timeout: Duration,
    pub network_timeout: Duration,
}

impl Default for ReviewOptions {
    fn default() -> Self {
        Self {
            git: PathBuf::from("git"),
            search_path: std::env::var("PATH").unwrap_or_default(),
            env: Vec::new(),
            git_timeout: GIT_STEP_TIMEOUT,
            forge_timeout: FORGE_TIMEOUT,
            op_timeout: OP_TIMEOUT,
            commit_timeout: COMMIT_TIMEOUT,
            network_timeout: NETWORK_TIMEOUT,
        }
    }
}

impl ReviewOptions {
    #[must_use]
    pub fn with_search_path(path: Option<&str>) -> Self {
        let mut options = Self::default();
        if let Some(path) = path.filter(|p| !p.trim().is_empty()) {
            path.clone_into(&mut options.search_path);
        }
        options
    }

    #[must_use]
    pub fn find(&self, name: &str) -> Option<PathBuf> {
        find_executable(&self.search_path, name)
    }

    pub(crate) fn tool_command(&self, program: &std::path::Path) -> Command {
        let mut command = Command::new(program);
        command.env("PATH", &self.search_path);
        command.envs(self.env.iter().map(|(k, v)| (k, v)));
        command
    }

    pub(crate) fn git_command(&self, dir: &std::path::Path) -> Command {
        let mut command = base_git_command(Command::new(&self.git), dir);
        command.env("GIT_OPTIONAL_LOCKS", "0");
        command.envs(self.env.iter().map(|(k, v)| (k, v)));
        command
    }

    #[must_use]
    pub fn resolve_git(&self) -> PathBuf {
        if self.git.components().count() > 1 {
            return self.git.clone();
        }
        let name = self.git.to_string_lossy();
        let inherited = std::env::var("PATH").unwrap_or_default();
        find_executable(&self.search_path, &name)
            .or_else(|| find_executable(&inherited, &name))
            .unwrap_or_else(|| self.git.clone())
    }

    /// `git -C dir` for operations that write: login `PATH` (hooks, credential helpers),
    /// no prompts and no editor.
    #[must_use]
    pub fn write_git_command(&self, dir: &std::path::Path) -> Command {
        let mut command = base_git_command(Command::new(self.resolve_git()), dir);
        command
            .env("PATH", &self.search_path)
            .env("GCM_INTERACTIVE", "never")
            .env("GIT_EDITOR", "true")
            .env("GIT_SEQUENCE_EDITOR", "true");
        command.envs(self.env.iter().map(|(k, v)| (k, v)));
        command
    }
}

fn base_git_command(mut command: Command, dir: &std::path::Path) -> Command {
    command
        .arg("-C")
        .arg(dir)
        .args(["-c", "core.quotepath=off"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C");
    for var in GIT_REPO_ENV {
        command.env_remove(var);
    }
    command
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Captured {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub overflow: bool,
    pub stderr: String,
}

impl Captured {
    #[must_use]
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    #[must_use]
    pub fn first_error_line(&self) -> String {
        let line = self
            .stderr
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("");
        if line.is_empty() {
            format!("exited with {}", self.status)
        } else {
            line.to_owned()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunError {
    NotFound,
    TimedOut(Duration),
    Failed(String),
}

/// Runs `command` with piped output, a deadline and a stdout cap. Blocking.
pub fn run_bounded(
    mut command: Command,
    timeout: Duration,
    max_bytes: usize,
) -> Result<Captured, RunError> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Err(RunError::NotFound),
        Err(err) => return Err(RunError::Failed(format!("cannot start: {err}"))),
    };
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(RunError::Failed("output pipes are unavailable".to_owned()));
    };
    let stdout = spawn_reader(out, max_bytes);
    let stderr = spawn_reader(err, STDERR_MAX_BYTES);
    let status = match wait_with_deadline(&mut child, timeout) {
        Waited::Exited(status) => status,
        Waited::TimedOut => return Err(RunError::TimedOut(timeout)),
        Waited::Failed(message) => return Err(RunError::Failed(message)),
    };
    let Ok((stdout, overflow)) = stdout.recv_timeout(READER_GRACE) else {
        return Err(RunError::Failed("output did not finish".to_owned()));
    };
    let stderr = stderr.recv_timeout(READER_GRACE).unwrap_or_default().0;
    Ok(Captured {
        status,
        stdout,
        overflow,
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

/// Runs a short git query and returns its stdout, or a one-line error.
pub fn git_query(
    dir: &std::path::Path,
    args: &[&str],
    options: &ReviewOptions,
    max_bytes: usize,
) -> Result<Captured, String> {
    let mut command = options.git_command(dir);
    command.args(args);
    match run_bounded(command, options.git_timeout, max_bytes) {
        Ok(captured) if captured.status.success() => Ok(captured),
        Ok(captured) => Err(captured.first_error_line()),
        Err(RunError::NotFound) => Err("git is not installed or not on PATH".to_owned()),
        Err(RunError::TimedOut(after)) => Err(format!(
            "git {} took longer than {}s",
            args.first().copied().unwrap_or_default(),
            after.as_secs()
        )),
        Err(RunError::Failed(message)) => Err(message),
    }
}
