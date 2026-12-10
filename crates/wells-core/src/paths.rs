//! Runtime paths and macOS Unix Domain Socket length validation.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::error::CoreError;

/// macOS `sockaddr_un.sun_path` maximum length in bytes (including trailing NUL).
pub const MACOS_SUN_PATH_LIMIT: usize = 104;

/// Environment variable overriding the Unix Domain Socket path.
pub const ENV_WELLS_SOCKET: &str = "WELLS_SOCKET";

/// Environment variable overriding the persistent state directory.
pub const ENV_WELLS_STATE_DIR: &str = "WELLS_STATE_DIR";

/// Environment variable overriding the daemon log directory.
pub const ENV_WELLS_LOG_DIR: &str = "WELLS_LOG_DIR";

/// Resolved filesystem paths used by the `wells` daemon and CLI clients.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimePaths {
    /// Unix Domain Socket path (guaranteed `< 104` bytes on macOS).
    pub socket_path: PathBuf,
    /// PID file located alongside `socket_path` (`daemon.pid`).
    pub pid_path: PathBuf,
    /// Persistent state directory (metadata, snapshots).
    pub state_dir: PathBuf,
    /// Log directory containing `daemon.log`.
    pub log_dir: PathBuf,
}

impl RuntimePaths {
    /// Resolves runtime paths using the current effective UID and process environment.
    pub fn resolve(socket_override: Option<&Path>) -> Result<Self, CoreError> {
        let uid = current_uid();
        Self::resolve_with_env(socket_override, uid, |key| std::env::var(key).ok())
    }

    /// Pure path resolver accepting an explicit UID and environment lookup closure.
    ///
    /// Precedence for `socket_path`:
    /// 1. `socket_override` (e.g., `--socket <PATH>`)
    /// 2. `WELLS_SOCKET` environment variable
    /// 3. `/tmp/wells-<uid>/daemon.sock`
    pub fn resolve_with_env<F>(
        socket_override: Option<&Path>,
        uid: u32,
        mut get_env: F,
    ) -> Result<Self, CoreError>
    where
        F: FnMut(&str) -> Option<String>,
    {
        let mut non_empty_env = |key: &str| -> Option<PathBuf> {
            get_env(key)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };

        let socket_path = match socket_override {
            Some(path) => path.to_path_buf(),
            None => {
                non_empty_env(ENV_WELLS_SOCKET).unwrap_or_else(|| default_socket_path_for_uid(uid))
            }
        };

        validate_socket_path(&socket_path)?;

        let pid_path = pid_path_for_socket(&socket_path);
        let home = non_empty_env("HOME");

        let state_dir = non_empty_env(ENV_WELLS_STATE_DIR).unwrap_or_else(|| match &home {
            Some(home_dir) => home_dir
                .join("Library")
                .join("Application Support")
                .join("wells"),
            None => PathBuf::from(format!("/tmp/wells-{uid}/state")),
        });

        let log_dir = non_empty_env(ENV_WELLS_LOG_DIR).unwrap_or_else(|| match &home {
            Some(home_dir) => home_dir.join("Library").join("Logs").join("wells"),
            None => PathBuf::from(format!("/tmp/wells-{uid}/logs")),
        });

        Ok(Self {
            socket_path,
            pid_path,
            state_dir,
            log_dir,
        })
    }

    /// Path to the daemon log file (`<log_dir>/daemon.log`).
    pub fn daemon_log_path(&self) -> PathBuf {
        self.log_dir.join("daemon.log")
    }

    /// Ensures the socket parent directory (with `0700` permissions), state dir, and log dir exist.
    pub fn ensure_dirs(&self) -> Result<(), CoreError> {
        if let Some(socket_parent) = self.socket_path.parent()
            && !socket_parent.as_os_str().is_empty()
        {
            fs::create_dir_all(socket_parent)?;
            if !is_shared_system_dir(socket_parent) {
                fs::set_permissions(socket_parent, fs::Permissions::from_mode(0o700))?;
            }
        }
        fs::create_dir_all(&self.state_dir)?;
        fs::create_dir_all(&self.log_dir)?;
        Ok(())
    }
}

/// Returns the default macOS Unix Domain Socket path for a given UID (`/tmp/wells-<uid>/daemon.sock`).
pub fn default_socket_path_for_uid(uid: u32) -> PathBuf {
    PathBuf::from(format!("/tmp/wells-{uid}/daemon.sock"))
}

/// Returns the PID file path alongside a given Unix socket (`<socket_parent>/daemon.pid`).
pub fn pid_path_for_socket(socket_path: &Path) -> PathBuf {
    match socket_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join("daemon.pid"),
        _ => PathBuf::from("daemon.pid"),
    }
}

/// Validates that a Unix Domain Socket path is non-empty and fits within macOS's 104-byte `sun_path`.
pub fn validate_socket_path(path: &Path) -> Result<(), CoreError> {
    let raw = path.as_os_str().as_encoded_bytes();
    if raw.is_empty() {
        return Err(CoreError::InvalidSocketPath {
            path: path.to_path_buf(),
            reason: "socket path must not be empty".to_owned(),
        });
    }
    if raw.len() >= MACOS_SUN_PATH_LIMIT {
        return Err(CoreError::SocketPathTooLong {
            path: path.to_path_buf(),
            len: raw.len(),
            limit: MACOS_SUN_PATH_LIMIT,
        });
    }
    Ok(())
}

/// Returns the current effective Unix user ID.
pub fn current_uid() -> u32 {
    // SAFETY: `geteuid` is always safe to call and has no failure conditions.
    unsafe { libc::geteuid() }
}

fn is_shared_system_dir(path: &Path) -> bool {
    matches!(
        path.to_str(),
        Some("/" | "/tmp" | "/private/tmp" | "/var/tmp" | "/private/var/tmp")
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn lookup_from<'a>(
        map: &'a HashMap<&'a str, &'a str>,
    ) -> impl FnMut(&str) -> Option<String> + 'a {
        move |key| map.get(key).map(|v| (*v).to_owned())
    }

    #[test]
    fn default_paths_use_short_uid_socket_and_macos_library_dirs() {
        let env = HashMap::from([("HOME", "/Users/alice")]);
        let paths = RuntimePaths::resolve_with_env(None, 501, lookup_from(&env))
            .expect("resolve default paths");

        assert_eq!(
            paths.socket_path,
            PathBuf::from("/tmp/wells-501/daemon.sock")
        );
        assert_eq!(paths.pid_path, PathBuf::from("/tmp/wells-501/daemon.pid"));
        assert_eq!(
            paths.state_dir,
            PathBuf::from("/Users/alice/Library/Application Support/wells")
        );
        assert_eq!(
            paths.log_dir,
            PathBuf::from("/Users/alice/Library/Logs/wells")
        );
        assert_eq!(
            paths.daemon_log_path(),
            PathBuf::from("/Users/alice/Library/Logs/wells/daemon.log")
        );
    }

    #[test]
    fn fallback_dirs_work_when_home_is_unset() {
        let env = HashMap::new();
        let paths = RuntimePaths::resolve_with_env(None, 502, lookup_from(&env))
            .expect("resolve without HOME");

        assert_eq!(
            paths.socket_path,
            PathBuf::from("/tmp/wells-502/daemon.sock")
        );
        assert_eq!(paths.state_dir, PathBuf::from("/tmp/wells-502/state"));
        assert_eq!(paths.log_dir, PathBuf::from("/tmp/wells-502/logs"));
    }

    #[test]
    fn env_overrides_and_cli_socket_precedence() {
        let env = HashMap::from([
            ("HOME", "/Users/alice"),
            ("WELLS_SOCKET", "/tmp/w-env/d.sock"),
            ("WELLS_STATE_DIR", "/tmp/w-env/st"),
            ("WELLS_LOG_DIR", "/tmp/w-env/lg"),
        ]);

        let from_env =
            RuntimePaths::resolve_with_env(None, 501, lookup_from(&env)).expect("env override");
        assert_eq!(from_env.socket_path, PathBuf::from("/tmp/w-env/d.sock"));
        assert_eq!(from_env.pid_path, PathBuf::from("/tmp/w-env/daemon.pid"));
        assert_eq!(from_env.state_dir, PathBuf::from("/tmp/w-env/st"));
        assert_eq!(from_env.log_dir, PathBuf::from("/tmp/w-env/lg"));

        // Explicit CLI --socket override beats WELLS_SOCKET.
        let cli_sock = Path::new("/tmp/w-cli/custom.sock");
        let from_cli = RuntimePaths::resolve_with_env(Some(cli_sock), 501, lookup_from(&env))
            .expect("cli override");
        assert_eq!(
            from_cli.socket_path,
            PathBuf::from("/tmp/w-cli/custom.sock")
        );
        assert_eq!(from_cli.pid_path, PathBuf::from("/tmp/w-cli/daemon.pid"));
        assert_eq!(from_cli.state_dir, PathBuf::from("/tmp/w-env/st"));
        assert_eq!(from_cli.log_dir, PathBuf::from("/tmp/w-env/lg"));
    }

    #[test]
    fn blank_env_values_are_ignored() {
        let env = HashMap::from([
            ("HOME", "/Users/alice"),
            ("WELLS_SOCKET", "   "),
            ("WELLS_STATE_DIR", ""),
            ("WELLS_LOG_DIR", "  \t "),
        ]);

        let paths = RuntimePaths::resolve_with_env(None, 501, lookup_from(&env))
            .expect("blank env falls back to defaults");
        assert_eq!(
            paths.socket_path,
            PathBuf::from("/tmp/wells-501/daemon.sock")
        );
        assert_eq!(
            paths.state_dir,
            PathBuf::from("/Users/alice/Library/Application Support/wells")
        );
        assert_eq!(
            paths.log_dir,
            PathBuf::from("/Users/alice/Library/Logs/wells")
        );
    }

    #[test]
    fn macos_socket_path_104_byte_boundary() {
        // 103 bytes + NUL == 104 bytes -> valid
        let prefix = "/tmp/";
        let ok_103 = format!("{prefix}{}", "a".repeat(103 - prefix.len()));
        assert_eq!(ok_103.len(), 103);
        assert!(validate_socket_path(Path::new(&ok_103)).is_ok());

        // 104 bytes + NUL == 105 bytes -> rejected
        let bad_104 = format!("{prefix}{}", "a".repeat(104 - prefix.len()));
        assert_eq!(bad_104.len(), 104);
        let err = validate_socket_path(Path::new(&bad_104)).expect_err("104 bytes must fail");
        assert!(matches!(
            err,
            CoreError::SocketPathTooLong {
                len: 104,
                limit: 104,
                ..
            }
        ));

        // Empty path rejected
        let empty_err = validate_socket_path(Path::new("")).expect_err("empty path must fail");
        assert!(matches!(empty_err, CoreError::InvalidSocketPath { .. }));
    }

    #[test]
    fn resolve_rejects_overlong_env_socket_path() {
        let long = format!("/tmp/{}", "x".repeat(105));
        let env = HashMap::from([("WELLS_SOCKET", long.as_str())]);
        let err = RuntimePaths::resolve_with_env(None, 501, lookup_from(&env))
            .expect_err("overlong WELLS_SOCKET must fail");
        assert!(matches!(err, CoreError::SocketPathTooLong { .. }));
    }
}
