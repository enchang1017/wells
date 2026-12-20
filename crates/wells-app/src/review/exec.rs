use std::io::Write;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::panels::git_changes::{READER_GRACE, spawn_reader};

pub const OP_OUTPUT_MAX_BYTES: usize = 256 * 1024;
const POLL: Duration = Duration::from_millis(10);
const KILL_GRACE: Duration = Duration::from_millis(800);

#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

impl PartialEq for CancelToken {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for CancelToken {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpOutput {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
}

impl OpOutput {
    #[must_use]
    pub fn combined(&self) -> String {
        let parts = [self.stderr.trim_end(), self.stdout.trim_end()];
        parts
            .iter()
            .filter(|part| !part.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpError {
    NotFound,
    TimedOut(Duration),
    Cancelled,
    Failed(String),
}

enum Finished {
    Exited(ExitStatus),
    Stopped(OpError),
}

fn signal_group(pgid: u32, signal: &str) {
    let _ = Command::new("/bin/kill")
        .args(["-s", signal, "--", &format!("-{pgid}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn stop_group(child: &mut Child) {
    let pgid = child.id();
    signal_group(pgid, "TERM");
    let deadline = Instant::now() + KILL_GRACE;
    while Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_))) {
            break;
        }
        thread::sleep(POLL);
    }
    signal_group(pgid, "KILL");
    let _ = child.kill();
    let _ = child.wait();
}

fn supervise(child: &mut Child, timeout: Duration, cancel: &CancelToken) -> Finished {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Finished::Exited(status),
            Ok(None) => {}
            Err(err) => {
                stop_group(child);
                return Finished::Stopped(OpError::Failed(format!("waiting failed: {err}")));
            }
        }
        if cancel.is_cancelled() {
            stop_group(child);
            return Finished::Stopped(OpError::Cancelled);
        }
        if Instant::now() >= deadline {
            stop_group(child);
            return Finished::Stopped(OpError::TimedOut(timeout));
        }
        thread::sleep(POLL);
    }
}

fn feed_stdin(child: &mut Child, input: Option<Vec<u8>>) {
    let Some(mut pipe) = child.stdin.take() else {
        return;
    };
    let Some(bytes) = input else {
        return;
    };
    thread::spawn(move || {
        let _ = pipe.write_all(&bytes);
    });
}

/// Runs `command` in its own process group with a deadline and a cancel token; on timeout or
/// cancel the whole group (hooks included) gets SIGTERM, then SIGKILL. Blocking.
pub fn run_cancellable(
    command: Command,
    input: Option<Vec<u8>>,
    timeout: Duration,
    cancel: &CancelToken,
) -> Result<OpOutput, OpError> {
    run_cancellable_capped(command, input, timeout, cancel, OP_OUTPUT_MAX_BYTES)
}

/// [`run_cancellable`] with a caller-chosen stdout cap; [`OpOutput::truncated`] reports overflow.
pub fn run_cancellable_capped(
    mut command: Command,
    input: Option<Vec<u8>>,
    timeout: Duration,
    cancel: &CancelToken,
    max_bytes: usize,
) -> Result<OpOutput, OpError> {
    command
        .process_group(0)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Err(OpError::NotFound),
        Err(err) => return Err(OpError::Failed(format!("cannot start: {err}"))),
    };
    feed_stdin(&mut child, input);
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
        stop_group(&mut child);
        return Err(OpError::Failed("output pipes are unavailable".to_owned()));
    };
    let stdout = spawn_reader(out, max_bytes);
    let stderr = spawn_reader(err, OP_OUTPUT_MAX_BYTES);
    let status = match supervise(&mut child, timeout, cancel) {
        Finished::Exited(status) => status,
        Finished::Stopped(error) => return Err(error),
    };
    let (stdout, truncated) = stdout.recv_timeout(READER_GRACE).unwrap_or_default();
    let stderr = stderr.recv_timeout(READER_GRACE).unwrap_or_default().0;
    Ok(OpOutput {
        success: status.success(),
        code: status.code(),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        truncated,
    })
}
