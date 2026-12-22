use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const GIT_REPO_ENV: [&str; 6] = [
    "GIT_DIR",
    "GIT_INDEX_FILE",
    "GIT_WORK_TREE",
    "GIT_PREFIX",
    "GIT_OBJECT_DIRECTORY",
    "GIT_COMMON_DIR",
];

pub trait GitRun {
    fn git(&self, dir: &Path, args: &[&str]) -> Result<String, String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemGit {
    pub program: PathBuf,
    pub env: Vec<(String, String)>,
}

impl Default for SystemGit {
    fn default() -> Self {
        Self {
            program: PathBuf::from("git"),
            env: Vec::new(),
        }
    }
}

impl GitRun for SystemGit {
    fn git(&self, dir: &Path, args: &[&str]) -> Result<String, String> {
        let mut command = Command::new(&self.program);
        command
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("LC_ALL", "C")
            .stdin(Stdio::null());
        for var in GIT_REPO_ENV {
            command.env_remove(var);
        }
        command.envs(self.env.iter().map(|(k, v)| (k, v)));
        let out = command.output().map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => "git is not installed or not on PATH".to_owned(),
            _ => format!("cannot run git: {err}"),
        })?;
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
        let stderr = String::from_utf8_lossy(&out.stderr);
        Err(stderr
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map_or_else(|| format!("exited with {}", out.status), str::to_owned))
    }
}

pub fn parse_worktree_branches(porcelain: &str) -> Vec<(PathBuf, Option<String>)> {
    let mut trees = Vec::new();
    for block in porcelain.split("\n\n") {
        let mut path = None;
        let mut branch = None;
        for line in block.lines() {
            if let Some(rest) = line.strip_prefix("worktree ") {
                path = Some(PathBuf::from(rest));
            } else if let Some(rest) = line.strip_prefix("branch ") {
                branch = Some(rest.strip_prefix("refs/heads/").unwrap_or(rest).to_owned());
            }
        }
        if let Some(path) = path {
            trees.push((path, branch));
        }
    }
    trees
}
