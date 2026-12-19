use std::io::{Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const POLL_INTERVAL: Duration = Duration::from_millis(5);
const READER_GRACE: Duration = Duration::from_secs(1);
const STDERR_MAX_BYTES: usize = 8 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutput {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub overflow: bool,
    pub stderr: String,
}

impl ToolOutput {
    #[must_use]
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    #[must_use]
    pub fn first_error_line(&self) -> String {
        self.stderr
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map_or_else(|| format!("exited with {}", self.status), str::to_owned)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolError {
    NotFound,
    TimedOut(Duration),
    Failed(String),
}

fn spawn_reader<R: Read + Send + 'static>(
    mut source: R,
    max_bytes: usize,
) -> mpsc::Receiver<(Vec<u8>, bool)> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut kept = Vec::new();
        let mut overflow = false;
        let mut chunk = [0_u8; 32 * 1024];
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

fn wait_until(child: &mut Child, timeout: Duration) -> Result<ExitStatus, ToolError> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(ToolError::TimedOut(timeout));
            }
            Ok(None) => thread::sleep(POLL_INTERVAL),
            Err(err) => return Err(ToolError::Failed(format!("waiting failed: {err}"))),
        }
    }
}

pub fn run_tool(
    mut command: Command,
    input: Option<Vec<u8>>,
    timeout: Duration,
    max_bytes: usize,
) -> Result<ToolOutput, ToolError> {
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Err(ToolError::NotFound),
        Err(err) => return Err(ToolError::Failed(format!("cannot start: {err}"))),
    };
    if let (Some(mut stdin), Some(bytes)) = (child.stdin.take(), input) {
        thread::spawn(move || {
            let _ = stdin.write_all(&bytes);
        });
    }
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(ToolError::Failed("output pipes are unavailable".to_owned()));
    };
    let stdout = spawn_reader(out, max_bytes);
    let stderr = spawn_reader(err, STDERR_MAX_BYTES);
    let status = wait_until(&mut child, timeout)?;
    let Ok((stdout, overflow)) = stdout.recv_timeout(READER_GRACE) else {
        return Err(ToolError::Failed("output did not finish".to_owned()));
    };
    let stderr = stderr.recv_timeout(READER_GRACE).unwrap_or_default().0;
    Ok(ToolOutput {
        status,
        stdout,
        overflow,
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}
