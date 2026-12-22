//! Finder-safe daemon launch environment and spawn working directory.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, UNIX_EPOCH};

use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;

use wells_core::AgentAdapter;
use wells_protocol::AgentKind;

/// Prefix used when the login shell cannot be asked for `PATH`.
const FALLBACK_PATH_PREFIX: &str =
    "/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin:/usr/local/sbin";

/// First executable file named `name` in the absolute entries of a `PATH` string.
pub fn find_executable(path: &str, name: &str) -> Option<PathBuf> {
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|candidate| {
            candidate
                .metadata()
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
}

/// Agent kinds whose CLI (or a detect alias) is on `path`; the shell is always available.
pub fn installed_agent_kinds<'a>(
    adapters: impl IntoIterator<Item = &'a AgentAdapter>,
    path: &str,
) -> HashSet<AgentKind> {
    adapters
        .into_iter()
        .filter(|adapter| {
            adapter.kind == AgentKind::Shell
                || std::iter::once(&adapter.cli_binary)
                    .chain(&adapter.detect_binaries)
                    .any(|binary| find_executable(path, binary).is_some())
        })
        .map(|adapter| adapter.kind.clone())
        .collect()
}

/// Returns a session cwd that is never the Finder launch directory `/`.
pub fn resolve_spawn_cwd(current: Option<&Path>, home: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = current
        && dir.as_os_str() != "/"
        && dir.is_dir()
    {
        return Some(dir.to_path_buf());
    }
    home.filter(|dir| dir.is_dir()).map(Path::to_path_buf)
}

/// Shell entries first, then GUI entries that are not already present.
pub fn merge_paths(shell_path: &str, gui_path: &str) -> String {
    let mut out = Vec::new();
    push_unique_entries(&mut out, shell_path);
    push_unique_entries(&mut out, gui_path);
    out.join(":")
}

/// Homebrew and `/usr/local` prefixes followed by the GUI `PATH`.
pub fn fallback_daemon_path(gui_path: &str) -> String {
    merge_paths(FALLBACK_PATH_PREFIX, gui_path)
}

/// Builds the `PATH` handed to a detached `wells-core`.
pub fn compose_daemon_path(shell_path: Option<&str>, gui_path: &str) -> String {
    match shell_path.map(str::trim).filter(|path| !path.is_empty()) {
        Some(path) => merge_paths(path, gui_path),
        None => fallback_daemon_path(gui_path),
    }
}

const PATH_MARKER: &str = "__WELLS_PATH__";

const USER_TOOL_DIRS: [&str; 8] = [
    ".local/bin",
    ".claude/local",
    ".npm-global/bin",
    ".bun/bin",
    ".volta/bin",
    ".cargo/bin",
    "Library/pnpm",
    ".opencode/bin",
];

/// Environment overlay applied when this process auto-starts `wells-core`.
pub fn daemon_launch_env() -> BTreeMap<String, String> {
    let gui = std::env::var("PATH").unwrap_or_default();
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "/bin/zsh".to_owned());
    let shell_path = login_shell_path(Path::new(&shell), Duration::from_secs(3));
    let composed = compose_daemon_path(shell_path.as_deref(), &gui);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let merged = merge_paths(&composed, &user_tool_path(home.as_deref()));
    let mut env = BTreeMap::new();
    if !merged.is_empty() {
        env.insert("PATH".to_owned(), merged);
    }
    env
}

/// Existing per-user CLI install directories that shell startup files usually add to `PATH`.
pub fn user_tool_path(home: Option<&Path>) -> String {
    let Some(home) = home else {
        return String::new();
    };
    USER_TOOL_DIRS
        .iter()
        .map(|dir| home.join(dir))
        .filter(|dir| dir.is_dir())
        .filter_map(|dir| dir.to_str().map(str::to_owned))
        .collect::<Vec<_>>()
        .join(":")
}

/// `PATH` from an interactive login shell (so `~/.zshrc` is read), else from a plain login shell.
pub fn login_shell_path(shell: &Path, timeout: Duration) -> Option<String> {
    let script = format!(r#"printf '\n{PATH_MARKER}%s{PATH_MARKER}\n' "$PATH""#);
    run_shell_for_path(shell, "-ilc", &script, timeout)
        .or_else(|| run_shell_for_path(shell, "-lc", &script, timeout))
}

/// Extracts the `PATH` printed between markers, ignoring anything startup files wrote around it.
pub fn parse_shell_path(output: &str) -> Option<String> {
    let start = output.find(PATH_MARKER)? + PATH_MARKER.len();
    let len = output[start..].find(PATH_MARKER)?;
    let path = output[start..start + len].trim();
    (!path.is_empty()).then(|| path.to_owned())
}

fn run_shell_for_path(
    shell: &Path,
    flags: &str,
    script: &str,
    timeout: Duration,
) -> Option<String> {
    let mut child = Command::new(shell)
        .args([flags, script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = String::new();
        let _ = stdout.read_to_string(&mut buf);
        let _ = tx.send(buf);
    });
    match rx.recv_timeout(timeout) {
        Ok(output) => {
            let _ = child.wait();
            parse_shell_path(&output)
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            None
        }
    }
}

/// Identity of a `wells` binary used to decide whether auto-start may run again.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BinaryStamp {
    path: PathBuf,
    len: u64,
    modified_ms: u128,
    mode: u32,
}

/// Remembers the last auto-start attempt so an unchanged failure does not retry every reconnect.
#[derive(Debug, Default)]
pub struct AutostartGate {
    last: Option<BinaryStamp>,
}

impl AutostartGate {
    /// Returns `true` when `path` differs from the previous attempt (or this is the first).
    pub fn should_attempt(&mut self, path: &Path) -> bool {
        let stamp = stamp_binary(path);
        if self.last.as_ref() == Some(&stamp) {
            return false;
        }
        self.last = Some(stamp);
        true
    }
}

fn stamp_binary(path: &Path) -> BinaryStamp {
    match fs::metadata(path) {
        Ok(meta) => BinaryStamp {
            path: path.to_path_buf(),
            len: meta.len(),
            modified_ms: meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|dur| dur.as_millis())
                .unwrap_or(0),
            mode: meta.permissions().mode(),
        },
        Err(_) => BinaryStamp {
            path: path.to_path_buf(),
            len: 0,
            modified_ms: 0,
            mode: 0,
        },
    }
}

fn push_unique_entries(out: &mut Vec<String>, path: &str) {
    for entry in path.split(':').filter(|entry| !entry.is_empty()) {
        if !out.iter().any(|existing| existing == entry) {
            out.push(entry.to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_agents_require_an_executable_cli_or_alias_on_path() {
        let root = std::env::temp_dir().join(format!("wells-installed-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let bin = root.join("bin");
        fs::create_dir_all(&bin).expect("bin dir");
        let write = |name: &str, mode: u32| {
            let file = bin.join(name);
            fs::write(&file, "#!/bin/sh\n").expect("write fake cli");
            fs::set_permissions(&file, fs::Permissions::from_mode(mode)).expect("chmod");
        };
        write("claude", 0o755);
        write("codex", 0o644);
        let registry = wells_core::AgentRegistry::builtin();
        let path = format!("relative/dir:{}", bin.display());
        let installed = installed_agent_kinds(registry.list(), &path);
        assert!(installed.contains(&AgentKind::Claude));
        assert!(installed.contains(&AgentKind::Shell));
        assert!(!installed.contains(&AgentKind::Codex));
        assert!(!installed.contains(&AgentKind::Gemini));
        assert_eq!(find_executable("", "claude"), None);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn spawn_cwd_uses_home_for_finder_root_and_keeps_a_real_directory() {
        let root = std::env::temp_dir().join(format!("wells-cwd-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let home = root.join("home");
        let work = root.join("work");
        fs::create_dir_all(&home).expect("home");
        fs::create_dir_all(&work).expect("work");

        assert_eq!(
            resolve_spawn_cwd(Some(Path::new("/")), Some(&home)),
            Some(home.clone())
        );
        assert_eq!(resolve_spawn_cwd(None, Some(&home)), Some(home.clone()));
        assert_eq!(
            resolve_spawn_cwd(Some(&work), Some(&home)),
            Some(work.clone())
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn merge_paths_prefers_shell_entries_then_new_gui_entries() {
        assert_eq!(
            merge_paths("/opt/homebrew/bin:/usr/bin", "/usr/bin:/bin:/usr/sbin"),
            "/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin"
        );
        assert_eq!(
            compose_daemon_path(None, "/usr/bin:/bin"),
            "/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin:/usr/local/sbin:/usr/bin:/bin"
        );
    }

    #[test]
    fn login_shell_path_reads_script_output() {
        let dir = std::env::temp_dir().join(format!("wells-shell-path-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        let script = dir.join("fake-shell");
        fs::write(
            &script,
            "#!/bin/sh\ncase \"$1\" in -ilc) echo 'zshrc banner'; printf '__WELLS_PATH__%s__WELLS_PATH__' '/from-zshrc:/usr/bin';; *) exit 1;; esac\n",
        )
        .expect("script");
        let mut perms = fs::metadata(&script).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).expect("chmod");

        let path = login_shell_path(&script, Duration::from_secs(2)).expect("path");
        assert_eq!(path, "/from-zshrc:/usr/bin");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn autostart_gate_retries_only_when_the_binary_changes() {
        let dir = std::env::temp_dir().join(format!("wells-autostart-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        let bin = dir.join("wells");

        let mut gate = AutostartGate::default();
        assert!(gate.should_attempt(&bin));
        assert!(!gate.should_attempt(&bin));

        fs::write(&bin, "v1").expect("write");
        assert!(gate.should_attempt(&bin));
        assert!(!gate.should_attempt(&bin));

        let mut perms = fs::metadata(&bin).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&bin, perms).expect("chmod");
        assert!(gate.should_attempt(&bin));

        fs::write(&bin, "v1-replaced").expect("rewrite");
        assert!(gate.should_attempt(&bin));
        assert!(!gate.should_attempt(&bin));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_shell_path_ignores_startup_noise_and_requires_markers() {
        assert_eq!(
            parse_shell_path("motd\n__WELLS_PATH__/a:/b__WELLS_PATH__\nbye").as_deref(),
            Some("/a:/b")
        );
        assert_eq!(parse_shell_path("/a:/b"), None);
        assert_eq!(parse_shell_path("__WELLS_PATH____WELLS_PATH__"), None);
    }

    #[test]
    fn login_shell_path_falls_back_to_a_plain_login_shell() {
        let sandbox = wells_test_harness::TestSandbox::new().expect("sandbox");
        let script = sandbox.root_dir().join("fake-shell");
        fs::write(
            &script,
            "#!/bin/sh\ncase \"$1\" in -lc) printf '__WELLS_PATH__%s__WELLS_PATH__' '/login-only';; *) exit 1;; esac\n",
        )
        .expect("script");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");
        assert_eq!(
            login_shell_path(&script, Duration::from_secs(2)).as_deref(),
            Some("/login-only")
        );
    }

    #[test]
    fn user_tool_path_lists_only_existing_install_dirs() {
        let sandbox = wells_test_harness::TestSandbox::new().expect("sandbox");
        let home = sandbox.root_dir().join("home");
        fs::create_dir_all(home.join(".local/bin")).expect("local bin");
        fs::create_dir_all(home.join(".bun/bin")).expect("bun bin");
        let path = user_tool_path(Some(&home));
        assert_eq!(
            path,
            format!(
                "{}:{}",
                home.join(".local/bin").display(),
                home.join(".bun/bin").display()
            )
        );
        assert_eq!(user_tool_path(None), "");
    }
}
