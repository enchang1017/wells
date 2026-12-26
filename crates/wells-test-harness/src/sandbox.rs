use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};

use crate::asserts::assert_valid_macos_socket_path;
use crate::mock_agents::MockAgentFactory;
use crate::process::ProcessGuard;

static SANDBOX_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Isolated macOS test environment with short Unix socket path, dedicated state/log dirs,
/// deterministic env variables, and automatic process/file cleanup on `Drop`.
pub struct TestSandbox {
    root_dir: PathBuf,
    socket_path: PathBuf,
    state_dir: PathBuf,
    log_dir: PathBuf,
    bin_dir: PathBuf,
    process_guard: ProcessGuard,
    keep_on_drop: bool,
}

/// Session identity variables inherited when tests run inside a Wells terminal; removed so
/// sandboxed `wells` calls behave like a plain terminal unless a test sets them explicitly.
pub const WELLS_SESSION_ENV: [&str; 7] = [
    "WELLS_SESSION_ID",
    "WELLS_SESSION_ADDRESS",
    "WELLS_SESSION_NAME",
    "WELLS_PARENT_SESSION_ID",
    "WELLS_TEAM_ID",
    "WELLS_TEAM_ROLE",
    "WELLS_AGENT_KIND",
];

/// Repository-locating variables that git exports to hooks; they must not leak into tests.
pub const GIT_REPO_ENV: [&str; 6] = [
    "GIT_DIR",
    "GIT_INDEX_FILE",
    "GIT_WORK_TREE",
    "GIT_PREFIX",
    "GIT_OBJECT_DIRECTORY",
    "GIT_COMMON_DIR",
];

impl TestSandbox {
    /// Creates a new isolated sandbox under `/tmp/w-<pid>-<seq>` with `0700` permissions.
    pub fn new() -> Result<Self> {
        let seq = SANDBOX_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let root_dir = PathBuf::from(format!("/tmp/w-{pid}-{seq}"));

        if root_dir.exists() {
            fs::remove_dir_all(&root_dir)
                .with_context(|| format!("failed to clear previous sandbox {:?}", root_dir))?;
        }

        let state_dir = root_dir.join("st");
        let log_dir = root_dir.join("lg");
        let bin_dir = root_dir.join("bin");
        let socket_path = root_dir.join("d.sock");

        let hermes_root = root_dir.join("hermes-root");

        for dir in [&root_dir, &state_dir, &log_dir, &bin_dir, &hermes_root] {
            fs::create_dir_all(dir)
                .with_context(|| format!("failed to create sandbox dir {:?}", dir))?;
        }
        fs::set_permissions(&root_dir, fs::Permissions::from_mode(0o700))
            .with_context(|| format!("failed to chmod 0700 {:?}", root_dir))?;

        assert_valid_macos_socket_path(&socket_path)?;

        Ok(Self {
            root_dir,
            socket_path,
            state_dir,
            log_dir,
            bin_dir,
            process_guard: ProcessGuard::new(),
            keep_on_drop: false,
        })
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    pub fn log_dir(&self) -> &Path {
        &self.log_dir
    }

    /// Sandbox-local Claude config directory exported as `CLAUDE_CONFIG_DIR`.
    pub fn claude_config_dir(&self) -> PathBuf {
        self.root_dir.join("claude-config")
    }

    /// Sandbox-local Codex home directory exported as `CODEX_HOME`.
    pub fn codex_home(&self) -> PathBuf {
        self.root_dir.join("codex-home")
    }

    pub fn hermes_root(&self) -> PathBuf {
        self.root_dir.join("hermes-root")
    }

    pub fn bin_dir(&self) -> &Path {
        &self.bin_dir
    }

    /// Returns a factory for creating executable mock agent scripts inside this sandbox.
    pub fn mock_agents(&self) -> MockAgentFactory<'_> {
        MockAgentFactory::new(&self.bin_dir)
    }

    /// Standard isolated environment variables passed to daemons, CLIs, and child processes.
    pub fn env_vars(&self) -> BTreeMap<String, String> {
        let mut env = BTreeMap::new();
        env.insert(
            "WELLS_SOCKET".to_string(),
            self.socket_path.to_string_lossy().into_owned(),
        );
        env.insert(
            "WELLS_STATE_DIR".to_string(),
            self.state_dir.to_string_lossy().into_owned(),
        );
        env.insert(
            "WELLS_LOG_DIR".to_string(),
            self.log_dir.to_string_lossy().into_owned(),
        );
        env.insert("WELLS_DISABLE_NOTIFICATIONS".to_string(), "1".to_string());
        env.insert("WELLS_QUOTA_STATUSLINE".to_string(), "0".to_string());
        env.insert(
            "CLAUDE_CONFIG_DIR".to_string(),
            self.claude_config_dir().to_string_lossy().into_owned(),
        );
        env.insert(
            "CODEX_HOME".to_string(),
            self.codex_home().to_string_lossy().into_owned(),
        );
        env.insert(
            "WELLS_HERMES_ROOT".to_string(),
            self.hermes_root().to_string_lossy().into_owned(),
        );
        env
    }

    /// Git environment that ignores the user's global and system config: a sandbox-local
    /// `gitconfig` with a fixed identity and `main` as the default branch.
    pub fn isolated_git_env(&self) -> Result<Vec<(String, String)>> {
        let config = self.root_dir.join("gitconfig");
        if !config.exists() {
            fs::write(
                &config,
                "[user]\n\tname = Wells Test\n\temail = test@example.com\n[init]\n\tdefaultBranch = main\n[commit]\n\tgpgsign = false\n",
            )
            .with_context(|| format!("failed to write {:?}", config))?;
        }
        Ok(vec![
            (
                "GIT_CONFIG_GLOBAL".to_owned(),
                config.to_string_lossy().into_owned(),
            ),
            ("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned()),
            ("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned()),
        ])
    }

    /// `git -C dir` with [`Self::isolated_git_env`], ignoring repository variables a git hook
    /// may have exported (`GIT_DIR`, `GIT_INDEX_FILE`, ...).
    pub fn git_command(&self, dir: &Path) -> Result<Command> {
        let mut cmd = Command::new("git");
        cmd.arg("-C").arg(dir).envs(self.isolated_git_env()?);
        for var in GIT_REPO_ENV {
            cmd.env_remove(var);
        }
        Ok(cmd)
    }

    /// Builds a [`Command`] pre-configured with this sandbox's isolated environment variables.
    pub fn command(&self, program: impl AsRef<Path>) -> Command {
        let mut cmd = Command::new(program.as_ref());
        for var in WELLS_SESSION_ENV {
            cmd.env_remove(var);
        }
        cmd.envs(self.env_vars());
        cmd
    }

    /// Spawns a command in its own process group tracked by this sandbox's leak guard.
    pub fn spawn_tracked(&mut self, cmd: Command) -> Result<u32> {
        self.process_guard.spawn_in_group(cmd)
    }

    /// Registers an externally spawned PID/PGID with the sandbox's leak guard.
    pub fn track_pgid(&mut self, pgid: u32) {
        self.process_guard.track_pgid(pgid);
    }

    /// Terminates all tracked processes and verifies zero process-group leaks.
    pub fn cleanup_processes(&mut self, grace: Duration) -> Result<()> {
        self.process_guard.cleanup_all(grace)
    }

    /// Asserts that no tracked process groups are still alive.
    pub fn assert_no_leaks(&mut self) -> Result<()> {
        self.process_guard.assert_no_leaks()
    }

    /// Optionally preserves the temp directory after drop (useful when debugging a failing test).
    pub fn keep_on_drop(&mut self, keep: bool) {
        self.keep_on_drop = keep;
    }
}

impl Drop for TestSandbox {
    fn drop(&mut self) {
        let _ = self.process_guard.cleanup_all(Duration::from_millis(300));
        if !self.keep_on_drop && self.root_dir.exists() {
            let _ = fs::remove_dir_all(&self.root_dir);
        }
    }
}
