use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread;
use std::time::{Duration, Instant};

use super::messages::MAX_LINE_BYTES;

const INBOUND_QUEUE: usize = 256;
const OUTBOUND_QUEUE: usize = 64;
pub const MAX_LOG_BYTES_PER_RUN: u64 = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchSpec {
    pub sandbox_exec: PathBuf,
    pub profile: String,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub log_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReaderEvent {
    Line(Vec<u8>),
    Oversized,
}

pub struct ChildHandle {
    child: Child,
    pub inbound: Receiver<ReaderEvent>,
    outbound: SyncSender<String>,
    pub dropped_inbound: Arc<AtomicU64>,
}

impl ChildHandle {
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    #[must_use]
    pub fn sender(&self) -> SyncSender<String> {
        self.outbound.clone()
    }

    pub fn try_wait(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().ok().flatten()
    }

    pub fn terminate(&mut self, grace: Duration) -> Option<ExitStatus> {
        let pgid = i32::try_from(self.child.id()).unwrap_or(0);
        if let Some(status) = self.try_wait() {
            signal_group(pgid, libc::SIGKILL);
            return Some(status);
        }
        signal_group(pgid, libc::SIGTERM);
        let deadline = Instant::now() + grace;
        while Instant::now() < deadline {
            if let Some(status) = self.try_wait() {
                signal_group(pgid, libc::SIGKILL);
                return Some(status);
            }
            thread::sleep(Duration::from_millis(20));
        }
        signal_group(pgid, libc::SIGKILL);
        self.child.wait().ok()
    }
}

impl Drop for ChildHandle {
    fn drop(&mut self) {
        if self.try_wait().is_none() {
            self.terminate(Duration::from_millis(200));
        }
    }
}

fn signal_group(pgid: i32, signal: i32) {
    if pgid > 1 {
        // SAFETY: `kill` only sends a signal to the extension's own process group.
        unsafe {
            libc::kill(-pgid, signal);
        }
    }
}

pub fn spawn_child(spec: &LaunchSpec) -> Result<ChildHandle, String> {
    let mut command = Command::new(&spec.sandbox_exec);
    command
        .arg("-p")
        .arg(&spec.profile)
        .arg(&spec.program)
        .args(&spec.args)
        .current_dir(&spec.cwd)
        .env_clear()
        .envs(spec.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let mut child = command
        .spawn()
        .map_err(|err| format!("cannot start {}: {err}", spec.sandbox_exec.display()))?;
    let stdout = child.stdout.take().ok_or("child stdout is missing")?;
    let stdin = child.stdin.take().ok_or("child stdin is missing")?;
    let stderr = child.stderr.take().ok_or("child stderr is missing")?;
    let dropped = Arc::new(AtomicU64::new(0));
    let (in_tx, in_rx) = sync_channel(INBOUND_QUEUE);
    let (out_tx, out_rx) = sync_channel::<String>(OUTBOUND_QUEUE);
    let reader_dropped = Arc::clone(&dropped);
    thread::spawn(move || read_lines(stdout, &in_tx, &reader_dropped));
    thread::spawn(move || write_lines(stdin, &out_rx));
    let log = open_log(&spec.log_path);
    thread::spawn(move || copy_stderr(stderr, log));
    Ok(ChildHandle {
        child,
        inbound: in_rx,
        outbound: out_tx,
        dropped_inbound: dropped,
    })
}

pub fn read_lines(source: impl Read, tx: &SyncSender<ReaderEvent>, dropped: &AtomicU64) {
    let mut reader = BufReader::with_capacity(16 * 1024, source);
    let mut line = Vec::new();
    let mut oversized = false;
    loop {
        let (consumed, done) = {
            let Ok(chunk) = reader.fill_buf() else { return };
            if chunk.is_empty() {
                return;
            }
            match chunk.iter().position(|b| *b == b'\n') {
                Some(pos) => {
                    if !oversized && line.len() + pos <= MAX_LINE_BYTES {
                        line.extend_from_slice(&chunk[..pos]);
                    } else {
                        oversized = true;
                    }
                    (pos + 1, true)
                }
                None => {
                    if !oversized && line.len() + chunk.len() <= MAX_LINE_BYTES {
                        line.extend_from_slice(chunk);
                    } else {
                        oversized = true;
                        line.clear();
                    }
                    (chunk.len(), false)
                }
            }
        };
        reader.consume(consumed);
        if done {
            let event = if oversized {
                ReaderEvent::Oversized
            } else {
                ReaderEvent::Line(std::mem::take(&mut line))
            };
            line.clear();
            oversized = false;
            if !deliver(tx, event, dropped) {
                return;
            }
        }
    }
}

fn deliver(tx: &SyncSender<ReaderEvent>, event: ReaderEvent, dropped: &AtomicU64) -> bool {
    match tx.try_send(event) {
        Ok(()) => true,
        Err(TrySendError::Full(_)) => {
            dropped.fetch_add(1, Ordering::Relaxed);
            true
        }
        Err(TrySendError::Disconnected(_)) => false,
    }
}

fn write_lines(mut stdin: ChildStdin, rx: &Receiver<String>) {
    while let Ok(line) = rx.recv() {
        if stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.flush())
            .is_err()
        {
            return;
        }
    }
}

fn open_log(path: &Path) -> Option<File> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok()?;
    }
    if std::fs::metadata(path).is_ok_and(|meta| meta.len() > 4 * MAX_LOG_BYTES_PER_RUN) {
        let _ = std::fs::rename(path, path.with_extension("log.1"));
    }
    OpenOptions::new().create(true).append(true).open(path).ok()
}

fn copy_stderr(stderr: impl Read, mut log: Option<File>) {
    let mut reader = BufReader::new(stderr);
    let mut written = 0u64;
    let mut buf = [0u8; 8192];
    loop {
        let Ok(read) = reader.read(&mut buf) else {
            return;
        };
        if read == 0 {
            return;
        }
        if written < MAX_LOG_BYTES_PER_RUN {
            if let Some(file) = log.as_mut() {
                let _ = file.write_all(&buf[..read]);
            }
            written += read as u64;
        }
    }
}

pub fn append_log(path: &Path, line: &str) {
    if let Some(mut file) = open_log(path) {
        let _ = writeln!(file, "{line}");
    }
}

pub fn send_line(tx: &SyncSender<String>, line: String) -> Result<(), String> {
    tx.try_send(line).map_err(|err| match err {
        TrySendError::Full(_) => "extension is not reading its input; message dropped".to_owned(),
        TrySendError::Disconnected(_) => "extension input is closed".to_owned(),
    })
}
