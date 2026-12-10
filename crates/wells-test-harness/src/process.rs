use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

/// Returns `true` if a process with `pid` still exists according to `kill(pid, 0)`.
///
/// Note: A zombie process that has not been reaped by its parent still returns `true`
/// until waited on; callers that own the [`Child`] handle should reap it via `try_wait`/`wait`.
pub fn is_process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    // SAFETY: `kill(pid, 0)` only checks process existence/permissions and sends no signal.
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        return true;
    }
    let err = std::io::Error::last_os_error();
    matches!(err.raw_os_error(), Some(libc::EPERM))
}

/// Returns `true` if any process in process group `pgid` still exists.
pub fn is_process_group_alive(pgid: u32) -> bool {
    if pgid == 0 {
        return false;
    }
    // SAFETY: `kill(-pgid, 0)` probes whether any process exists in the group without signaling.
    let rc = unsafe { libc::kill(-(pgid as libc::pid_t), 0) };
    if rc == 0 {
        return true;
    }
    let err = std::io::Error::last_os_error();
    matches!(err.raw_os_error(), Some(libc::EPERM))
}

/// Terminates an entire process group (`-pgid`) via `SIGTERM`, escalating to `SIGKILL` after `grace`.
pub fn kill_process_group(pgid: u32, grace: Duration) -> Result<()> {
    if pgid == 0 || !is_process_group_alive(pgid) {
        return Ok(());
    }

    // SAFETY: Sending SIGTERM to a dedicated test process group created with `process_group(0)`.
    let _ = unsafe { libc::kill(-(pgid as libc::pid_t), libc::SIGTERM) };

    let deadline = Instant::now() + grace;
    while Instant::now() < deadline {
        if !is_process_group_alive(pgid) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    // Escalate to SIGKILL for stubborn or signal-trapping children.
    // SAFETY: Sending SIGKILL to the same dedicated test process group.
    let _ = unsafe { libc::kill(-(pgid as libc::pid_t), libc::SIGKILL) };

    let kill_deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < kill_deadline {
        if !is_process_group_alive(pgid) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    if is_process_group_alive(pgid) {
        bail!("process group {} remained alive after SIGKILL", pgid);
    }
    Ok(())
}

/// Tracks processes spawned during a test and guarantees zero leaked children/groups on teardown.
#[derive(Debug, Default)]
pub struct ProcessGuard {
    children: Vec<Child>,
    tracked_pgids: Vec<u32>,
}

impl ProcessGuard {
    pub fn new() -> Self {
        Self::default()
    }

    /// Spawns `cmd` in its own dedicated process group (`pgid == pid`) and tracks it for cleanup.
    pub fn spawn_in_group(&mut self, mut cmd: Command) -> Result<u32> {
        cmd.process_group(0);
        let child = cmd
            .spawn()
            .context("failed to spawn tracked child process")?;
        let pid = child.id();
        self.tracked_pgids.push(pid);
        self.children.push(child);
        Ok(pid)
    }

    /// Tracks an externally spawned PID/PGID (e.g., a daemon started by CLI) for leak checks & cleanup.
    pub fn track_pgid(&mut self, pgid: u32) {
        if pgid > 0 && !self.tracked_pgids.contains(&pgid) {
            self.tracked_pgids.push(pgid);
        }
    }

    /// Reaps any already-exited child handles so zombies do not linger.
    pub fn reap_exited(&mut self) {
        self.children
            .retain_mut(|child| matches!(child.try_wait(), Ok(None)));
    }

    /// Terminates every tracked process group (`SIGTERM` -> `SIGKILL`) and reaps all direct children.
    pub fn cleanup_all(&mut self, grace: Duration) -> Result<()> {
        for &pgid in &self.tracked_pgids {
            let _ = kill_process_group(pgid, grace);
        }
        for mut child in self.children.drain(..) {
            let pid = child.id();
            let _ = kill_process_group(pid, Duration::from_millis(100));
            let _ = child.wait();
        }
        self.assert_no_leaks()
    }

    /// Verifies that none of the tracked PIDs or process groups remain alive.
    pub fn assert_no_leaks(&mut self) -> Result<()> {
        self.reap_exited();
        let leaked: Vec<u32> = self
            .tracked_pgids
            .iter()
            .copied()
            .filter(|&pgid| is_process_group_alive(pgid))
            .collect();
        if !leaked.is_empty() {
            bail!("detected leaked process group(s): {:?}", leaked);
        }
        Ok(())
    }
}

impl Drop for ProcessGuard {
    fn drop(&mut self) {
        let _ = self.cleanup_all(Duration::from_millis(300));
    }
}
