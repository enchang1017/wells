//! Crash-safe JSON state files: write to a sibling temp file, `fsync`, then atomically `rename`.

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::CoreError;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

const TEMP_MARKER: &str = ".tmp-";

/// Atomically replaces `path` with the pretty-printed JSON encoding of `value`.
///
/// Readers concurrently opening `path` observe either the complete previous contents or the
/// complete new contents, never a partial write.
pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), CoreError> {
    let mut encoded =
        serde_json::to_vec_pretty(value).map_err(|err| CoreError::InvalidStateFile {
            path: path.to_path_buf(),
            detail: format!("serialization failed: {err}"),
        })?;
    encoded.push(b'\n');
    write_bytes_atomic(path, &encoded)
}

/// Atomically replaces `path` with `bytes` (mode `0600`) via a synced sibling temp file.
pub fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<(), CoreError> {
    let parent = parent_dir(path);
    fs::create_dir_all(&parent)?;
    let temp_path = temp_path_for(path);

    let result = write_and_sync(&temp_path, bytes).and_then(|()| fs::rename(&temp_path, path));
    if let Err(err) = result {
        let _ = fs::remove_file(&temp_path);
        return Err(err.into());
    }

    if let Ok(dir) = File::open(&parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Reads and decodes a JSON state file, returning `Ok(None)` when it does not exist.
pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, CoreError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|err| CoreError::InvalidStateFile {
            path: path.to_path_buf(),
            detail: err.to_string(),
        })
}

/// Returns `true` for in-flight temp files created by [`write_json_atomic`].
pub fn is_temp_state_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with('.') && name.contains(TEMP_MARKER))
}

fn write_and_sync(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn parent_dir(path: &Path) -> PathBuf {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

fn temp_path_for(path: &Path) -> PathBuf {
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "state".to_owned());
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp_name = format!(".{file_name}{TEMP_MARKER}{}-{seq}", std::process::id());
    parent_dir(path).join(temp_name)
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    static DIR_SEQ: AtomicU64 = AtomicU64::new(0);

    pub(crate) struct TempDir(PathBuf);

    impl TempDir {
        pub(crate) fn new(label: &str) -> Self {
            let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("wells-{label}-{}-{seq}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        pub(crate) fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::test_support::TempDir;
    use super::*;

    #[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
    struct Sample {
        name: String,
        count: u32,
    }

    fn sample(count: u32) -> Sample {
        Sample {
            name: "agent".to_owned(),
            count,
        }
    }

    fn dir_entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .expect("read dir")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn round_trips_and_overwrites_without_leaving_temp_files() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = TempDir::new("statefile");
        let path = tmp.path().join("record.json");

        write_json_atomic(&path, &sample(1)).expect("first write");
        write_json_atomic(&path, &sample(2)).expect("second write");

        let loaded: Option<Sample> = read_json(&path).expect("read");
        assert_eq!(loaded, Some(sample(2)));
        assert_eq!(dir_entries(tmp.path()), vec!["record.json".to_owned()]);
        let mode = fs::metadata(&path).expect("metadata").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "state file must have 0600 permissions");
    }

    #[test]
    fn creates_missing_parent_directories() {
        let tmp = TempDir::new("statefile");
        let path = tmp.path().join("a").join("b").join("record.json");
        write_json_atomic(&path, &sample(7)).expect("write nested");
        assert_eq!(read_json::<Sample>(&path).expect("read"), Some(sample(7)));
    }

    #[test]
    fn missing_file_reads_as_none() {
        let tmp = TempDir::new("statefile");
        let loaded: Option<Sample> = read_json(&tmp.path().join("absent.json")).expect("read");
        assert_eq!(loaded, None);
    }

    #[test]
    fn corrupt_and_truncated_files_report_invalid_state_file() {
        let tmp = TempDir::new("statefile");
        for (file, body) in [
            ("garbage.json", "not json"),
            ("truncated.json", "{\"name\":\"agent\",\"cou"),
            ("wrong-shape.json", "[1,2,3]"),
            ("empty.json", ""),
        ] {
            let path = tmp.path().join(file);
            fs::write(&path, body).expect("write corrupt");
            match read_json::<Sample>(&path) {
                Err(CoreError::InvalidStateFile { path: p, .. }) => assert_eq!(p, path),
                other => panic!("expected InvalidStateFile for {file}, got {other:?}"),
            }
        }
    }

    #[test]
    fn failed_rename_cleans_up_temp_file_and_leaves_target_untouched() {
        let tmp = TempDir::new("statefile");
        let target_dir = tmp.path().join("record.json");
        fs::create_dir_all(target_dir.join("occupied")).expect("make dir at target");

        let err = write_json_atomic(&target_dir, &sample(3)).expect_err("rename onto dir fails");
        assert!(matches!(err, CoreError::Io(_)), "got {err:?}");
        assert_eq!(dir_entries(tmp.path()), vec!["record.json".to_owned()]);
        assert!(target_dir.join("occupied").is_dir());
    }

    #[test]
    fn temp_file_detection_matches_only_writer_temp_names() {
        let temp = temp_path_for(Path::new("/x/abcd1234.json"));
        assert!(is_temp_state_file(&temp));
        assert!(!is_temp_state_file(Path::new("/x/abcd1234.json")));
        assert!(!is_temp_state_file(Path::new("/x/.hidden.json")));
        assert!(!is_temp_state_file(Path::new("/x/a.tmp-1.json")));
    }

    #[test]
    fn temp_paths_are_unique_siblings() {
        let target = Path::new("/state/sessions/abcd.json");
        let a = temp_path_for(target);
        let b = temp_path_for(target);
        assert_ne!(a, b);
        assert_eq!(a.parent(), target.parent());
    }
}
