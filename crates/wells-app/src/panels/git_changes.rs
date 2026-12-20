use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

pub const GIT_TIMEOUT: Duration = Duration::from_secs(5);
pub const GIT_MAX_FILES: usize = 500;
pub const GIT_MAX_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const STDERR_MAX_BYTES: usize = 4096;
const POLL_INTERVAL: Duration = Duration::from_millis(5);
pub(crate) const READER_GRACE: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitFile {
    pub code: String,
    pub path: String,
    pub orig_path: Option<String>,
}

impl GitFile {
    #[must_use]
    pub fn is_untracked(&self) -> bool {
        self.code == "??"
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GitChanges {
    pub branch: Option<String>,
    pub files: Vec<GitFile>,
    pub total: usize,
    pub complete: bool,
}

impl GitChanges {
    #[must_use]
    pub fn hidden(&self) -> usize {
        self.total.saturating_sub(self.files.len())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitPanelState {
    NoFolder,
    Missing(String),
    NotRepo(String),
    Changes { dir: String, changes: GitChanges },
    TimedOut { dir: String, after: Duration },
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitLoadOptions {
    pub program: PathBuf,
    pub timeout: Duration,
    pub max_files: usize,
    pub max_bytes: usize,
    pub env: Vec<(String, String)>,
}

impl Default for GitLoadOptions {
    fn default() -> Self {
        Self {
            program: PathBuf::from("git"),
            timeout: GIT_TIMEOUT,
            max_files: GIT_MAX_FILES,
            max_bytes: GIT_MAX_BYTES,
            env: Vec::new(),
        }
    }
}

#[must_use]
pub fn parse_branch_header(header: &str) -> Option<String> {
    let rest = header.strip_prefix("## ")?.trim();
    for prefix in ["No commits yet on ", "Initial commit on "] {
        if let Some(branch) = rest.strip_prefix(prefix) {
            return Some(branch.trim().to_owned());
        }
    }
    if rest.starts_with("HEAD (no branch)") {
        return Some("HEAD (detached)".to_owned());
    }
    let name = rest.split("...").next().unwrap_or(rest);
    let name = name.split(" [").next().unwrap_or(name).trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// Parses `git status --porcelain=v1 -z --branch`, keeping at most `max_files` entries.
#[must_use]
pub fn parse_porcelain_z(raw: &[u8], max_files: usize, complete: bool) -> GitChanges {
    let text = String::from_utf8_lossy(raw);
    let mut records = text.split('\0').filter(|r| !r.is_empty()).peekable();
    let mut changes = GitChanges {
        complete,
        ..GitChanges::default()
    };
    if let Some(header) = records.next_if(|r| r.starts_with("## ")) {
        changes.branch = parse_branch_header(header);
    }
    while let Some(record) = records.next() {
        if record.len() < 4 || !record.is_char_boundary(2) {
            continue;
        }
        let (code, path) = (&record[..2], &record[3..]);
        let renamed = code.contains('R') || code.contains('C');
        let orig_path = if renamed {
            records.next().map(str::to_owned)
        } else {
            None
        };
        changes.total += 1;
        if changes.files.len() < max_files {
            changes.files.push(GitFile {
                code: code.to_owned(),
                path: path.to_owned(),
                orig_path,
            });
        }
    }
    changes
}

pub(crate) fn spawn_reader<R: Read + Send + 'static>(
    mut source: R,
    max_bytes: usize,
) -> mpsc::Receiver<(Vec<u8>, bool)> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut kept = Vec::new();
        let mut overflow = false;
        let mut chunk = [0_u8; 64 * 1024];
        loop {
            match source.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let room = max_bytes.saturating_sub(kept.len());
                    kept.extend_from_slice(&chunk[..n.min(room)]);
                    overflow |= n > room;
                }
            }
        }
        let _ = tx.send((kept, overflow));
    });
    rx
}

pub(crate) enum Waited {
    Exited(ExitStatus),
    TimedOut,
    Failed(String),
}

pub(crate) fn wait_with_deadline(child: &mut Child, timeout: Duration) -> Waited {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Waited::Exited(status),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Waited::TimedOut;
            }
            Ok(None) => thread::sleep(POLL_INTERVAL),
            Err(err) => return Waited::Failed(format!("waiting for git failed: {err}")),
        }
    }
}

fn git_command(dir: &Path, options: &GitLoadOptions) -> Command {
    let mut command = Command::new(&options.program);
    command
        .arg("-C")
        .arg(dir)
        .args(["-c", "core.quotepath=off", "status", "--porcelain=v1", "-z"])
        .args(["--branch", "--untracked-files=normal"])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C")
        .envs(options.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for var in crate::review::GIT_REPO_ENV {
        command.env_remove(var);
    }
    command
}

fn interpret(
    dir: &Path,
    status: ExitStatus,
    stdout: (Vec<u8>, bool),
    stderr: &[u8],
    max_files: usize,
) -> GitPanelState {
    let shown = dir.display().to_string();
    if status.success() {
        let changes = parse_porcelain_z(&stdout.0, max_files, !stdout.1);
        return GitPanelState::Changes {
            dir: shown,
            changes,
        };
    }
    let message = String::from_utf8_lossy(stderr);
    if message.to_lowercase().contains("not a git repository") {
        return GitPanelState::NotRepo(shown);
    }
    let first = message.lines().next().unwrap_or("").trim();
    GitPanelState::Failed(if first.is_empty() {
        format!("git status exited with {status}")
    } else {
        first.to_owned()
    })
}

/// Runs `git status` in `dir` with a deadline and output caps. Blocking: call off the UI thread.
#[must_use]
pub fn load_git_changes(dir: &Path, options: &GitLoadOptions) -> GitPanelState {
    if !dir.exists() {
        return GitPanelState::Missing(dir.display().to_string());
    }
    if !dir.is_dir() {
        return GitPanelState::Failed(format!("{} is not a folder", dir.display()));
    }
    let mut child = match git_command(dir, options).spawn() {
        Ok(child) => child,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return GitPanelState::Failed("git is not installed or not on PATH".to_owned());
        }
        Err(err) => return GitPanelState::Failed(format!("cannot run git: {err}")),
    };
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
        let _ = child.kill();
        return GitPanelState::Failed("git output pipes are unavailable".to_owned());
    };
    let stdout = spawn_reader(out, options.max_bytes);
    let stderr = spawn_reader(err, STDERR_MAX_BYTES);
    let status = match wait_with_deadline(&mut child, options.timeout) {
        Waited::Exited(status) => status,
        Waited::TimedOut => {
            return GitPanelState::TimedOut {
                dir: dir.display().to_string(),
                after: options.timeout,
            };
        }
        Waited::Failed(message) => return GitPanelState::Failed(message),
    };
    let Ok(stdout) = stdout.recv_timeout(READER_GRACE) else {
        return GitPanelState::Failed("git output did not finish".to_owned());
    };
    let stderr = stderr.recv_timeout(READER_GRACE).unwrap_or_default().0;
    interpret(dir, status, stdout, &stderr, options.max_files)
}
