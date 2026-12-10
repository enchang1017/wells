//! Copy-truncate rotation for the daemon log (`daemon.log` → `daemon.log.1..N`, ADR-0007).

use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;

/// Default size above which `daemon.log` is rotated (10 MiB).
pub const DEFAULT_LOG_ROTATE_THRESHOLD_BYTES: u64 = 10 * 1024 * 1024;

/// Default number of rotated files kept (`daemon.log.1` through `daemon.log.3`).
pub const DEFAULT_LOG_ROTATE_KEEP: usize = 3;

/// Default interval between background rotation checks.
pub const DEFAULT_LOG_ROTATE_INTERVAL: Duration = Duration::from_secs(60);

/// Size threshold and retention count for log rotation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogRotationPolicy {
    /// Rotate once the log grows strictly larger than this many bytes.
    pub threshold_bytes: u64,
    /// Number of rotated generations to keep.
    pub keep: usize,
}

impl Default for LogRotationPolicy {
    fn default() -> Self {
        Self {
            threshold_bytes: DEFAULT_LOG_ROTATE_THRESHOLD_BYTES,
            keep: DEFAULT_LOG_ROTATE_KEEP,
        }
    }
}

impl LogRotationPolicy {
    /// Returns `true` when a log of `size` bytes must be rotated.
    pub fn should_rotate(&self, size: u64) -> bool {
        size > self.threshold_bytes
    }
}

/// Outcome of a single rotation check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RotationOutcome {
    /// The log was copied to `.1` and truncated.
    Rotated,
    /// The log is at or below the threshold.
    BelowThreshold,
    /// The log file does not exist.
    Missing,
}

/// Returns the path of rotated generation `generation` (`<log>.<generation>`).
pub fn rotated_log_path(log_path: &Path, generation: usize) -> PathBuf {
    let mut raw = log_path.as_os_str().to_owned();
    raw.push(format!(".{generation}"));
    PathBuf::from(raw)
}

/// Rotates `log_path` with copy-truncate if it exceeds the policy threshold.
pub fn rotate_if_needed(
    log_path: &Path,
    policy: &LogRotationPolicy,
) -> io::Result<RotationOutcome> {
    let size = match fs::metadata(log_path) {
        Ok(meta) => meta.len(),
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(RotationOutcome::Missing),
        Err(err) => return Err(err),
    };
    if !policy.should_rotate(size) {
        return Ok(RotationOutcome::BelowThreshold);
    }
    copy_truncate(log_path, policy.keep)?;
    Ok(RotationOutcome::Rotated)
}

fn copy_truncate(log_path: &Path, keep: usize) -> io::Result<()> {
    if keep > 0 {
        shift_generations(log_path, keep)?;
        fs::copy(log_path, rotated_log_path(log_path, 1))?;
    }
    OpenOptions::new().write(true).open(log_path)?.set_len(0)
}

fn shift_generations(log_path: &Path, keep: usize) -> io::Result<()> {
    for generation in (1..keep).rev() {
        let from = rotated_log_path(log_path, generation);
        match fs::rename(&from, rotated_log_path(log_path, generation + 1)) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

/// Spawns a background task that checks `log_path` immediately and then every `period`.
///
/// Failures are reported on stderr and never terminate the task.
pub fn spawn_log_rotation_task(
    log_path: PathBuf,
    policy: LogRotationPolicy,
    period: Duration,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(period);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            run_rotation_check(log_path.clone(), policy).await;
        }
    })
}

async fn run_rotation_check(log_path: PathBuf, policy: LogRotationPolicy) {
    let display = log_path.display().to_string();
    let result = tokio::task::spawn_blocking(move || rotate_if_needed(&log_path, &policy)).await;
    match result {
        Ok(Ok(_)) => {}
        Ok(Err(err)) => eprintln!("wells-core: log rotation failed for {display}: {err}"),
        Err(err) => eprintln!("wells-core: log rotation task for {display} panicked: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("wells-logrotate-{}-{seq}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        fn log(&self) -> PathBuf {
            self.0.join("daemon.log")
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn policy(threshold_bytes: u64, keep: usize) -> LogRotationPolicy {
        LogRotationPolicy {
            threshold_bytes,
            keep,
        }
    }

    fn read(path: &Path) -> String {
        fs::read_to_string(path).expect("read file")
    }

    #[test]
    fn default_policy_matches_adr() {
        let p = LogRotationPolicy::default();
        assert_eq!(p.threshold_bytes, 10 * 1024 * 1024);
        assert_eq!(p.keep, 3);
        assert_eq!(DEFAULT_LOG_ROTATE_INTERVAL, Duration::from_secs(60));
    }

    #[test]
    fn threshold_is_strictly_greater_than() {
        let p = policy(10, 3);
        assert!(!p.should_rotate(0));
        assert!(!p.should_rotate(9));
        assert!(!p.should_rotate(10));
        assert!(p.should_rotate(11));
        assert!(p.should_rotate(u64::MAX));
    }

    #[test]
    fn rotated_paths_append_generation_suffix() {
        let log = Path::new("/x/daemon.log");
        assert_eq!(rotated_log_path(log, 1), PathBuf::from("/x/daemon.log.1"));
        assert_eq!(rotated_log_path(log, 3), PathBuf::from("/x/daemon.log.3"));
    }

    #[test]
    fn missing_log_is_reported_without_error() {
        let tmp = TempDir::new();
        let outcome = rotate_if_needed(&tmp.log(), &policy(1, 3)).expect("no error");
        assert_eq!(outcome, RotationOutcome::Missing);
        assert!(!rotated_log_path(&tmp.log(), 1).exists());
    }

    #[test]
    fn log_at_threshold_is_left_untouched() {
        let tmp = TempDir::new();
        fs::write(tmp.log(), "0123456789").expect("write log");
        let outcome = rotate_if_needed(&tmp.log(), &policy(10, 3)).expect("check");
        assert_eq!(outcome, RotationOutcome::BelowThreshold);
        assert_eq!(read(&tmp.log()), "0123456789");
        assert!(!rotated_log_path(&tmp.log(), 1).exists());
    }

    #[test]
    fn oversized_log_is_copied_to_first_generation_and_truncated() {
        let tmp = TempDir::new();
        fs::write(tmp.log(), "hello world").expect("write log");
        let outcome = rotate_if_needed(&tmp.log(), &policy(5, 3)).expect("rotate");
        assert_eq!(outcome, RotationOutcome::Rotated);
        assert_eq!(read(&rotated_log_path(&tmp.log(), 1)), "hello world");
        assert_eq!(fs::metadata(tmp.log()).expect("log").len(), 0);
    }

    #[test]
    fn generations_shift_in_order_and_oldest_is_dropped() {
        let tmp = TempDir::new();
        let log = tmp.log();
        let p = policy(1, 3);
        for content in ["first!", "second", "third!", "fourth"] {
            fs::write(&log, content).expect("write log");
            assert_eq!(
                rotate_if_needed(&log, &p).expect("rotate"),
                RotationOutcome::Rotated
            );
        }
        assert_eq!(read(&rotated_log_path(&log, 1)), "fourth");
        assert_eq!(read(&rotated_log_path(&log, 2)), "third!");
        assert_eq!(read(&rotated_log_path(&log, 3)), "second");
        assert!(!rotated_log_path(&log, 4).exists());
    }

    #[test]
    fn keep_one_overwrites_single_generation() {
        let tmp = TempDir::new();
        let log = tmp.log();
        for content in ["aaaa", "bbbb"] {
            fs::write(&log, content).expect("write log");
            rotate_if_needed(&log, &policy(1, 1)).expect("rotate");
        }
        assert_eq!(read(&rotated_log_path(&log, 1)), "bbbb");
        assert!(!rotated_log_path(&log, 2).exists());
    }

    #[test]
    fn keep_zero_only_truncates() {
        let tmp = TempDir::new();
        fs::write(tmp.log(), "discard me").expect("write log");
        let outcome = rotate_if_needed(&tmp.log(), &policy(1, 0)).expect("rotate");
        assert_eq!(outcome, RotationOutcome::Rotated);
        assert_eq!(fs::metadata(tmp.log()).expect("log").len(), 0);
        assert!(!rotated_log_path(&tmp.log(), 1).exists());
    }

    #[test]
    fn append_mode_writer_continues_at_start_after_truncate() {
        use std::io::Write;

        let tmp = TempDir::new();
        let mut writer = OpenOptions::new()
            .create(true)
            .append(true)
            .open(tmp.log())
            .expect("open append");
        writer.write_all(b"before rotation\n").expect("write");
        rotate_if_needed(&tmp.log(), &policy(1, 3)).expect("rotate");
        writer.write_all(b"after\n").expect("write");
        drop(writer);
        assert_eq!(read(&tmp.log()), "after\n");
        assert_eq!(read(&rotated_log_path(&tmp.log(), 1)), "before rotation\n");
    }

    #[test]
    fn rotation_errors_surface_for_unreadable_parent() {
        let tmp = TempDir::new();
        let log = tmp.0.join("not-a-dir").join("daemon.log");
        fs::write(tmp.0.join("not-a-dir"), "file").expect("write blocker");
        let err = rotate_if_needed(&log, &policy(1, 3)).expect_err("must fail");
        assert_ne!(err.kind(), io::ErrorKind::NotFound);
    }
}
