//! PID file I/O and stale-PID classification helpers.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use crate::error::CoreError;

/// Classification of a daemon PID file for stale-socket recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PidStatus {
    /// No PID file exists on disk.
    Missing,
    /// PID file exists and points to a currently alive OS process.
    Alive(u32),
    /// PID file exists, but the recorded OS process is no longer alive.
    Dead(u32),
    /// PID file exists, but contains empty, zero, or non-numeric data.
    Corrupt,
}

/// Returns `true` if the OS reports a process with `pid` currently exists (`kill(pid, 0)`).
pub fn is_process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    // SAFETY: `kill(pid, 0)` performs an existence/permission check and delivers no signal.
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        return true;
    }
    matches!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM)
    )
}

/// Pure classifier for PID file text using a caller-supplied liveness predicate.
pub fn classify_pid_content<F>(raw: Option<&str>, is_alive: F) -> PidStatus
where
    F: FnOnce(u32) -> bool,
{
    let Some(content) = raw else {
        return PidStatus::Missing;
    };
    let trimmed = content.trim();
    match trimmed.parse::<u32>() {
        Ok(pid) if pid > 0 => {
            if is_alive(pid) {
                PidStatus::Alive(pid)
            } else {
                PidStatus::Dead(pid)
            }
        }
        _ => PidStatus::Corrupt,
    }
}

/// Reads a PID file if present, returning `Ok(None)` when the file does not exist.
pub fn read_pid_file(path: &Path) -> Result<Option<u32>, CoreError> {
    let raw = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(CoreError::Io(err)),
    };

    let trimmed = raw.trim();
    match trimmed.parse::<u32>() {
        Ok(pid) if pid > 0 => Ok(Some(pid)),
        _ => Err(CoreError::InvalidPidFile {
            path: path.to_path_buf(),
            detail: format!("expected positive integer PID, got {trimmed:?}"),
        }),
    }
}

/// Inspects a PID file on disk and classifies it as missing, alive, dead, or corrupt.
pub fn inspect_pid_file(path: &Path) -> Result<PidStatus, CoreError> {
    let raw = match fs::read_to_string(path) {
        Ok(content) => Some(content),
        Err(err) if err.kind() == ErrorKind::NotFound => None,
        Err(err) => return Err(CoreError::Io(err)),
    };
    Ok(classify_pid_content(raw.as_deref(), is_process_alive))
}

/// Atomically writes `pid` to `path` via a sibling temporary file and rename.
pub fn write_pid_file(path: &Path, pid: u32) -> Result<(), CoreError> {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("daemon.pid");
    let tmp_path = path.with_file_name(format!(".{file_name}.{pid}.tmp"));
    fs::write(&tmp_path, format!("{pid}\n"))?;
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(CoreError::Io(err));
    }
    Ok(())
}

/// Removes a PID file if it exists, ignoring `NotFound`.
pub fn remove_pid_file(path: &Path) -> Result<(), CoreError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(CoreError::Io(err)),
    }
}

/// Removes `path` only if its recorded PID matches `expected_pid`.
pub fn remove_pid_file_if_matches(path: &Path, expected_pid: u32) -> Result<(), CoreError> {
    match read_pid_file(path) {
        Ok(Some(pid)) if pid == expected_pid => remove_pid_file(path),
        Ok(Some(_)) | Ok(None) => Ok(()),
        Err(_) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_pid_path(label: &str) -> PathBuf {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "wells-pid-test-{}-{}-{}.pid",
            std::process::id(),
            label,
            seq
        ))
    }

    #[test]
    fn classify_pid_content_covers_missing_alive_dead_and_corrupt() {
        assert_eq!(classify_pid_content(None, |_| true), PidStatus::Missing);
        assert_eq!(
            classify_pid_content(Some("12345\n"), |p| p == 12345),
            PidStatus::Alive(12345)
        );
        assert_eq!(
            classify_pid_content(Some("  99999  \n"), |_| false),
            PidStatus::Dead(99999)
        );
        assert_eq!(
            classify_pid_content(Some("0\n"), |_| true),
            PidStatus::Corrupt
        );
        assert_eq!(classify_pid_content(Some(""), |_| true), PidStatus::Corrupt);
        assert_eq!(
            classify_pid_content(Some("   \n"), |_| true),
            PidStatus::Corrupt
        );
        assert_eq!(
            classify_pid_content(Some("-5"), |_| true),
            PidStatus::Corrupt
        );
        assert_eq!(
            classify_pid_content(Some("not-a-pid"), |_| true),
            PidStatus::Corrupt
        );
    }

    #[test]
    fn write_read_and_conditional_remove_pid_file() {
        let path = temp_pid_path("rw");
        let _ = fs::remove_file(&path);

        assert_eq!(
            read_pid_file(&path).expect("missing pid returns None"),
            None
        );

        write_pid_file(&path, 4242).expect("write pid");
        assert_eq!(read_pid_file(&path).expect("read pid"), Some(4242));

        // Removing with a non-matching PID preserves the file.
        remove_pid_file_if_matches(&path, 9999).expect("non-matching remove is no-op");
        assert_eq!(read_pid_file(&path).expect("pid still intact"), Some(4242));

        // Removing with matching PID deletes the file.
        remove_pid_file_if_matches(&path, 4242).expect("matching remove deletes");
        assert_eq!(read_pid_file(&path).expect("pid removed"), None);
    }

    #[test]
    fn read_pid_file_rejects_corrupt_content() {
        let path = temp_pid_path("corrupt");
        fs::write(&path, "abc\n").expect("write corrupt pid");

        let err = read_pid_file(&path).expect_err("corrupt pid must error");
        assert!(matches!(err, CoreError::InvalidPidFile { .. }));

        let status = inspect_pid_file(&path).expect("inspect corrupt pid");
        assert_eq!(status, PidStatus::Corrupt);

        remove_pid_file(&path).expect("cleanup corrupt pid");
    }

    #[test]
    fn current_process_is_reported_alive_and_zero_is_dead() {
        assert!(is_process_alive(std::process::id()));
        assert!(!is_process_alive(0));
    }
}
