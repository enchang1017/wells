use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command as TokioCommand;
use tokio::sync::watch;

use crate::machine::{MachineConfig, MachineError};
use crate::machine_mgmt::{
    SshExecSpec, SshFailureKind, build_ssh_exec_spec, classify_ssh_failure, terminate_process_group,
};

pub const MAX_DIR_ENTRIES: usize = 2_000;
pub const REMOTE_DIR_HEADER: &str = "WELLS-DIR ";
pub const REMOTE_CD_FAILED_EXIT: i32 = 3;
pub const REMOTE_LIST_COMMAND: &str = "sh -c 'IFS= read -r d; [ -n \"$d\" ] || d=$HOME; \
cd -P -- \"$d\" 2>/dev/null || exit 3; printf \"%s%s\\n\" \"WELLS-DIR \" \"$PWD\"; \
for f in * .*; do case $f in .|..) continue;; esac; [ -d \"$f\" ] && printf \"%s\\n\" \"$f\"; done; \
exit 0'";

const MAX_STDOUT_BYTES: usize = 4 * 1024 * 1024;
const KILL_GRACE: Duration = Duration::from_millis(300);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirListing {
    pub dir: String,
    pub entries: Vec<String>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirListError {
    InvalidPath(String),
    NotADirectory(String),
    Ssh(SshFailureKind),
    Malformed(String),
    Io(String),
}

impl DirListError {
    pub fn message(&self) -> String {
        match self {
            Self::InvalidPath(reason) => reason.clone(),
            Self::NotADirectory(dir) => format!("Cannot open {dir}"),
            Self::Ssh(kind) => kind.message().to_owned(),
            Self::Malformed(reason) => format!("Unexpected listing output: {reason}"),
            Self::Io(reason) => reason.clone(),
        }
    }
}

impl std::fmt::Display for DirListError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

fn is_listable_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.chars().any(char::is_control)
}

fn finish(dir: String, mut entries: Vec<String>) -> DirListing {
    entries.sort_by_key(|name| (name.to_lowercase(), name.clone()));
    entries.dedup();
    let truncated = entries.len() > MAX_DIR_ENTRIES;
    entries.truncate(MAX_DIR_ENTRIES);
    DirListing {
        dir,
        entries,
        truncated,
    }
}

pub fn list_local_dirs(dir: &Path) -> Result<DirListing, DirListError> {
    if !dir.is_absolute() {
        return Err(DirListError::InvalidPath(format!(
            "{} is not an absolute path",
            dir.display()
        )));
    }
    let shown = dir.display().to_string();
    let read = std::fs::read_dir(dir).map_err(|_| DirListError::NotADirectory(shown.clone()))?;
    let entries = read
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            (is_listable_name(&name) && entry.path().is_dir()).then_some(name)
        })
        .take(MAX_DIR_ENTRIES + 1)
        .collect();
    Ok(finish(shown, entries))
}

pub fn encode_list_request(path: &str) -> Result<String, DirListError> {
    if path.chars().any(|c| matches!(c, '\0' | '\n' | '\r')) {
        return Err(DirListError::InvalidPath(
            "Folder paths cannot contain line breaks".to_owned(),
        ));
    }
    if !path.is_empty() && !path.starts_with('/') {
        return Err(DirListError::InvalidPath(format!(
            "{path} is not an absolute path"
        )));
    }
    Ok(format!("{path}\n"))
}

pub fn parse_remote_listing(stdout: &str) -> Result<DirListing, DirListError> {
    let mut lines = stdout.split('\n');
    let dir = lines
        .by_ref()
        .find_map(|line| line.strip_prefix(REMOTE_DIR_HEADER))
        .filter(|dir| dir.starts_with('/'))
        .ok_or_else(|| DirListError::Malformed("missing directory header".to_owned()))?;
    let entries = lines
        .filter(|name| is_listable_name(name))
        .take(MAX_DIR_ENTRIES + 1)
        .map(str::to_owned)
        .collect();
    Ok(finish(dir.to_owned(), entries))
}

pub fn build_remote_list_spec(
    config: &MachineConfig,
    connect_timeout_secs: u64,
) -> Result<SshExecSpec, MachineError> {
    build_ssh_exec_spec(config, false, connect_timeout_secs, &[REMOTE_LIST_COMMAND])
}

pub struct RemoteRun {
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    pub cancelled: bool,
}

pub fn interpret_remote_run(run: &RemoteRun, requested: &str) -> Result<DirListing, DirListError> {
    if !run.timed_out && !run.cancelled && run.exit_code == Some(0) {
        return parse_remote_listing(&run.stdout);
    }
    if !run.timed_out && !run.cancelled && run.exit_code == Some(REMOTE_CD_FAILED_EXIT) {
        let shown = if requested.is_empty() {
            "the home folder"
        } else {
            requested
        };
        return Err(DirListError::NotADirectory(shown.to_owned()));
    }
    Err(DirListError::Ssh(classify_ssh_failure(
        run.exit_code,
        run.signal,
        &run.stderr,
        run.timed_out,
        run.cancelled,
    )))
}

pub async fn list_remote_dirs(
    spec: &SshExecSpec,
    path: &str,
    timeout: Duration,
    cancel_rx: watch::Receiver<bool>,
) -> Result<DirListing, DirListError> {
    let request = encode_list_request(path)?;
    let run = run_with_stdin(spec, request.into_bytes(), timeout, cancel_rx)
        .await
        .map_err(|err| DirListError::Io(format!("Cannot run ssh: {err}")))?;
    interpret_remote_run(&run, path)
}

async fn wait_for_cancel(mut cancel_rx: watch::Receiver<bool>) {
    loop {
        if *cancel_rx.borrow() {
            return;
        }
        if cancel_rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

async fn read_capped<R: tokio::io::AsyncRead + Unpin>(pipe: Option<R>) -> String {
    let mut buf = Vec::new();
    if let Some(pipe) = pipe {
        let _ = pipe
            .take(MAX_STDOUT_BYTES as u64)
            .read_to_end(&mut buf)
            .await;
    }
    String::from_utf8_lossy(&buf).into_owned()
}

pub(crate) async fn run_with_stdin(
    spec: &SshExecSpec,
    input: Vec<u8>,
    timeout: Duration,
    cancel_rx: watch::Receiver<bool>,
) -> std::io::Result<RemoteRun> {
    let mut child = TokioCommand::new(&spec.program)
        .args(&spec.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()?;
    let pid = child.id();
    if let Some(mut stdin) = child.stdin.take() {
        tokio::spawn(async move {
            let _ = stdin.write_all(&input).await;
            let _ = stdin.shutdown().await;
        });
    }
    let stdout_task = tokio::spawn(read_capped(child.stdout.take()));
    let stderr_task = tokio::spawn(read_capped(child.stderr.take()));
    let (status, timed_out, cancelled) = tokio::select! {
        status = child.wait() => (Some(status?), false, false),
        _ = tokio::time::sleep(timeout) => (None, true, false),
        _ = wait_for_cancel(cancel_rx) => (None, false, true),
    };
    if status.is_none() {
        if let Some(pid) = pid {
            terminate_process_group(pid, KILL_GRACE).await;
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    let grace = Duration::from_millis(500);
    let stdout = tokio::time::timeout(grace, stdout_task).await;
    let stderr = tokio::time::timeout(grace, stderr_task).await;
    Ok(RemoteRun {
        exit_code: status.and_then(|s| s.code()),
        signal: status.and_then(|s| s.signal()),
        stdout: stdout.ok().and_then(Result::ok).unwrap_or_default(),
        stderr: stderr.ok().and_then(Result::ok).unwrap_or_default(),
        timed_out,
        cancelled,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use wells_test_harness::TestSandbox;

    use super::*;

    fn machine(extra: &[&str], port: Option<u16>) -> MachineConfig {
        let mut config = MachineConfig::new(
            "dev@build.example.com",
            Some("build"),
            port,
            None,
            PathBuf::from("/tmp/w-test/m-build.sock"),
        )
        .expect("config");
        config.extra_ssh_args = extra.iter().map(|s| (*s).to_owned()).collect();
        config
    }

    fn run(code: Option<i32>, stdout: &str, stderr: &str) -> RemoteRun {
        RemoteRun {
            exit_code: code,
            signal: None,
            stdout: stdout.to_owned(),
            stderr: stderr.to_owned(),
            timed_out: false,
            cancelled: false,
        }
    }

    #[test]
    fn remote_spec_is_batch_mode_strict_and_uses_registry_options() {
        let config = machine(
            &["-J", "jump.example.com", "-i", "~/.ssh/id_build"],
            Some(2222),
        );
        let spec = build_remote_list_spec(&config, 7).expect("spec");
        let args = spec.args.join(" ");
        assert!(args.contains("ConnectTimeout=7"));
        assert!(args.contains("BatchMode=yes"));
        assert!(args.contains("StrictHostKeyChecking=yes"));
        assert!(!args.contains("StrictHostKeyChecking=no"));
        assert!(args.contains("-p 2222"));
        assert!(args.contains("-J jump.example.com"));
        assert!(args.contains("-i ~/.ssh/id_build"));
        let dash = spec.args.iter().position(|a| a == "--").expect("--");
        assert_eq!(spec.args[dash + 1], "dev@build.example.com");
        assert_eq!(spec.args[dash + 2..], [REMOTE_LIST_COMMAND.to_owned()]);
    }

    #[test]
    fn remote_command_is_a_constant_free_of_shell_hazards() {
        let inner = REMOTE_LIST_COMMAND
            .strip_prefix("sh -c '")
            .and_then(|rest| rest.strip_suffix('\''))
            .expect("single quoted script");
        assert!(!inner.contains('\''));
        assert!(!inner.contains('!'));
        assert!(!inner.contains('`'));
        assert!(!inner.contains("\\\\"));
        assert!(inner.contains("read -r d"));
        assert!(inner.contains("cd -P -- \"$d\""));
    }

    #[test]
    fn request_path_never_reaches_argv() {
        let config = machine(&[], None);
        let spec = build_remote_list_spec(&config, 5).expect("spec");
        let hostile = "/tmp/x'; rm -rf ~; echo '$(id)";
        assert_eq!(
            encode_list_request(hostile).expect("encoded"),
            format!("{hostile}\n")
        );
        assert!(spec.args.iter().all(|arg| !arg.contains("rm -rf")));
    }

    #[test]
    fn request_rejects_line_breaks_nul_and_relative_paths() {
        assert_eq!(encode_list_request("").expect("home"), "\n");
        for bad in ["/a\nb", "/a\rb", "/a\0b", "relative", "~/x"] {
            assert!(
                matches!(encode_list_request(bad), Err(DirListError::InvalidPath(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn parses_header_and_sorts_folders_without_case() {
        let out = "WELLS-DIR /home/dev\nzeta\nAlpha\n.config\n.\n..\nbeta\n\n";
        let listing = parse_remote_listing(out).expect("listing");
        assert_eq!(listing.dir, "/home/dev");
        assert_eq!(listing.entries, [".config", "Alpha", "beta", "zeta"]);
        assert!(!listing.truncated);
    }

    #[test]
    fn parse_keeps_spaces_drops_control_chars_and_needs_a_header() {
        let listing =
            parse_remote_listing("WELLS-DIR /srv\nmy app\nbad\u{1b}[31m\n").expect("listing");
        assert_eq!(listing.entries, ["my app"]);
        let banner = parse_remote_listing("Welcome!\nWELLS-DIR /\nusr\n").expect("banner");
        assert_eq!(
            (banner.dir.as_str(), banner.entries),
            ("/", vec!["usr".to_owned()])
        );
        for bad in ["", "garbage\n", "WELLS-DIR relative\n"] {
            assert!(
                matches!(parse_remote_listing(bad), Err(DirListError::Malformed(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn parse_truncates_huge_listings() {
        let mut out = String::from("WELLS-DIR /big\n");
        for i in 0..(MAX_DIR_ENTRIES + 50) {
            out.push_str(&format!("d{i:05}\n"));
        }
        let listing = parse_remote_listing(&out).expect("listing");
        assert_eq!(listing.entries.len(), MAX_DIR_ENTRIES);
        assert!(listing.truncated);
    }

    #[test]
    fn interprets_exit_codes_and_ssh_failures() {
        let ok = interpret_remote_run(&run(Some(0), "WELLS-DIR /x\na\n", ""), "/x");
        assert_eq!(ok.expect("ok").entries, ["a"]);
        let missing = interpret_remote_run(&run(Some(3), "", ""), "/nope");
        assert_eq!(
            missing,
            Err(DirListError::NotADirectory("/nope".to_owned()))
        );
        let home = interpret_remote_run(&run(Some(3), "", ""), "");
        assert_eq!(home.unwrap_err().message(), "Cannot open the home folder");
        let auth = interpret_remote_run(
            &run(Some(255), "", "dev@build: Permission denied (publickey)."),
            "",
        );
        assert!(matches!(
            auth,
            Err(DirListError::Ssh(SshFailureKind::AuthRequired { .. }))
        ));
        let mut slow = run(None, "", "");
        slow.timed_out = true;
        assert!(matches!(
            interpret_remote_run(&slow, "/x"),
            Err(DirListError::Ssh(SshFailureKind::Timeout { .. }))
        ));
    }

    #[test]
    fn local_listing_returns_only_folders_including_hidden() {
        let sandbox = TestSandbox::new().expect("sandbox");
        let root = sandbox.root_dir().join("tree");
        for dir in ["src", "Docs", ".git", "target/debug"] {
            fs::create_dir_all(root.join(dir)).expect("dir");
        }
        fs::write(root.join("Cargo.toml"), "").expect("file");
        let listing = list_local_dirs(&root).expect("listing");
        assert_eq!(listing.entries, [".git", "Docs", "src", "target"]);
        assert_eq!(listing.dir, root.display().to_string());
        assert!(matches!(
            list_local_dirs(&root.join("missing")),
            Err(DirListError::NotADirectory(_))
        ));
        assert!(matches!(
            list_local_dirs(Path::new("relative")),
            Err(DirListError::InvalidPath(_))
        ));
    }
}
