//! macOS `launchd` LaunchAgent plist generation and `launchctl` orchestration (ADR-0007).

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use crate::error::CoreError;
use crate::paths::{ENV_WELLS_LOG_DIR, ENV_WELLS_SOCKET, ENV_WELLS_STATE_DIR, RuntimePaths};

/// LaunchAgent label registered with `launchd`.
pub const LAUNCHD_LABEL: &str = "dev.wells.daemon";

/// Environment variable overriding the `launchctl` executable path.
pub const ENV_WELLS_LAUNCHCTL: &str = "WELLS_LAUNCHCTL";

/// Default system `launchctl` executable path.
pub const DEFAULT_LAUNCHCTL_PATH: &str = "/bin/launchctl";

/// Arguments appended after the `wells` executable in `ProgramArguments`.
pub const LAUNCHD_PROGRAM_ARGS: [&str; 4] = ["server", "run", "--foreground", "--launchd"];

/// `PATH` written into the plist when the installing process has no usable `PATH`.
pub const LAUNCHD_FALLBACK_PATH: &str =
    "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

const ENV_PATH: &str = "PATH";
const ENV_LOCALE_KEYS: [&str; 3] = ["LANG", "LC_ALL", "LC_CTYPE"];

const LAUNCHD_PROCESS_TYPE: &str = "Background";
const PLIST_FILE_MODE: u32 = 0o644;
const LAUNCHCTL_NOT_LOADED_EXIT_CODES: [i32; 2] = [3, 113];
const LAUNCHCTL_NOT_LOADED_MARKERS: [&str; 3] = [
    "No such process",
    "Could not find service",
    "Could not find specified service",
];

const PLIST_HEADER: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
    "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" ",
    "\"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
    "<plist version=\"1.0\">\n<dict>\n",
);
const PLIST_FOOTER: &str = "</dict>\n</plist>\n";

/// Escapes the five XML special characters (`& < > " '`).
pub fn xml_escape(raw: &str) -> String {
    raw.chars()
        .fold(String::with_capacity(raw.len()), |mut out, ch| {
            match ch {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '"' => out.push_str("&quot;"),
                '\'' => out.push_str("&apos;"),
                other => out.push(other),
            }
            out
        })
}

fn path_str(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn string_entry(indent: &str, key: &str, value: &str) -> String {
    format!(
        "{indent}<key>{}</key>\n{indent}<string>{}</string>\n",
        xml_escape(key),
        xml_escape(value)
    )
}

fn program_arguments_entry(exe_path: &Path) -> String {
    let items: String = std::iter::once(path_str(exe_path))
        .chain(LAUNCHD_PROGRAM_ARGS.iter().map(|arg| (*arg).to_owned()))
        .map(|arg| format!("\t\t<string>{}</string>\n", xml_escape(&arg)))
        .collect();
    format!("\t<key>ProgramArguments</key>\n\t<array>\n{items}\t</array>\n")
}

/// Login-session environment captured at install time and forwarded to the daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchdEnv {
    /// `PATH` for the daemon and the sessions it spawns.
    pub path: String,
    /// Locale variables (`LANG`, `LC_ALL`, `LC_CTYPE`) that were set and non-blank.
    pub locale: Vec<(String, String)>,
}

impl LaunchdEnv {
    /// Captures `PATH` and locale variables from an environment lookup.
    pub fn from_lookup<F>(get_env: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let non_blank = |key: &str| get_env(key).filter(|v| !v.trim().is_empty());
        let locale = ENV_LOCALE_KEYS
            .iter()
            .filter_map(|key| non_blank(key).map(|value| ((*key).to_owned(), value)))
            .collect();
        Self {
            path: non_blank(ENV_PATH).unwrap_or_else(|| LAUNCHD_FALLBACK_PATH.to_owned()),
            locale,
        }
    }

    /// Captures `PATH` and locale variables from the current process environment.
    pub fn capture() -> Self {
        Self::from_lookup(|key| std::env::var(key).ok())
    }
}

fn environment_vars(paths: &RuntimePaths, env: &LaunchdEnv) -> Vec<(String, String)> {
    let wells = [
        (ENV_WELLS_LOG_DIR, &paths.log_dir),
        (ENV_WELLS_SOCKET, &paths.socket_path),
        (ENV_WELLS_STATE_DIR, &paths.state_dir),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_owned(), path_str(value)));
    let mut vars: Vec<(String, String)> = env
        .locale
        .iter()
        .cloned()
        .chain(std::iter::once((ENV_PATH.to_owned(), env.path.clone())))
        .chain(wells)
        .collect();
    vars.sort_by(|a, b| a.0.cmp(&b.0));
    vars
}

fn environment_entry(paths: &RuntimePaths, env: &LaunchdEnv) -> String {
    let items: String = environment_vars(paths, env)
        .iter()
        .map(|(key, value)| string_entry("\t\t", key, value))
        .collect();
    format!("\t<key>EnvironmentVariables</key>\n\t<dict>\n{items}\t</dict>\n")
}

const KEEP_ALIVE_ENTRY: &str = concat!(
    "\t<key>RunAtLoad</key>\n\t<true/>\n",
    "\t<key>KeepAlive</key>\n\t<dict>\n",
    "\t\t<key>SuccessfulExit</key>\n\t\t<false/>\n",
    "\t</dict>\n",
);

/// Renders the LaunchAgent property list XML for `exe_path`, runtime paths, and captured env.
pub fn render_plist(exe_path: &Path, paths: &RuntimePaths, env: &LaunchdEnv) -> String {
    let log_path = path_str(&paths.daemon_log_path());
    [
        PLIST_HEADER.to_owned(),
        string_entry("\t", "Label", LAUNCHD_LABEL),
        program_arguments_entry(exe_path),
        KEEP_ALIVE_ENTRY.to_owned(),
        string_entry("\t", "ProcessType", LAUNCHD_PROCESS_TYPE),
        environment_entry(paths, env),
        string_entry("\t", "StandardOutPath", &log_path),
        string_entry("\t", "StandardErrorPath", &log_path),
        PLIST_FOOTER.to_owned(),
    ]
    .concat()
}

/// Returns `<home>/Library/LaunchAgents/dev.wells.daemon.plist`.
pub fn default_plist_path_for_home(home: &Path) -> PathBuf {
    home.join("Library")
        .join("LaunchAgents")
        .join(format!("{LAUNCHD_LABEL}.plist"))
}

/// Resolves the default plist path from an environment lookup (`HOME`).
pub fn default_plist_path_with_env<F>(get_env: F) -> Result<PathBuf, CoreError>
where
    F: Fn(&str) -> Option<String>,
{
    get_env("HOME")
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .map(|home| default_plist_path_for_home(Path::new(&home)))
        .ok_or(CoreError::HomeDirUnavailable)
}

/// Resolves the default plist path from the process environment.
pub fn default_plist_path() -> Result<PathBuf, CoreError> {
    default_plist_path_with_env(|key| std::env::var(key).ok())
}

/// Returns the per-user GUI launchd domain target (`gui/<uid>`).
pub fn gui_domain(uid: u32) -> String {
    format!("gui/{uid}")
}

/// Returns the fully qualified service target (`gui/<uid>/dev.wells.daemon`).
pub fn service_target(uid: u32) -> String {
    format!("{}/{LAUNCHD_LABEL}", gui_domain(uid))
}

/// Arguments for `launchctl bootstrap gui/<uid> <plist>`.
pub fn bootstrap_args(uid: u32, plist_path: &Path) -> Vec<String> {
    vec![
        "bootstrap".to_owned(),
        gui_domain(uid),
        path_str(plist_path),
    ]
}

/// Arguments for `launchctl bootout gui/<uid>/dev.wells.daemon`.
pub fn bootout_args(uid: u32) -> Vec<String> {
    vec!["bootout".to_owned(), service_target(uid)]
}

/// Returns `true` when a failed `launchctl bootout` only means the service was not loaded.
pub fn is_not_loaded_bootout(code: Option<i32>, stderr: &str) -> bool {
    code.is_some_and(|c| LAUNCHCTL_NOT_LOADED_EXIT_CODES.contains(&c))
        || LAUNCHCTL_NOT_LOADED_MARKERS
            .iter()
            .any(|marker| stderr.contains(marker))
}

/// Resolves the `launchctl` program from an environment lookup (`WELLS_LAUNCHCTL`).
pub fn launchctl_program_with_env<F>(get_env: F) -> PathBuf
where
    F: Fn(&str) -> Option<String>,
{
    get_env(ENV_WELLS_LAUNCHCTL)
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .map_or_else(|| PathBuf::from(DEFAULT_LAUNCHCTL_PATH), PathBuf::from)
}

/// Result of a `launchctl bootout` call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootoutOutcome {
    /// The service was loaded and has been removed.
    Unloaded,
    /// The service was not loaded; nothing to do.
    NotLoaded,
}

/// Thin wrapper around the `launchctl` executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launchctl {
    program: PathBuf,
}

impl Launchctl {
    /// Uses `WELLS_LAUNCHCTL` when set, otherwise `/bin/launchctl`.
    pub fn from_env() -> Self {
        Self::with_program(launchctl_program_with_env(|key| std::env::var(key).ok()))
    }

    /// Uses an explicit `launchctl` executable path.
    pub fn with_program(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
        }
    }

    /// Path of the `launchctl` executable.
    pub fn program(&self) -> &Path {
        &self.program
    }

    fn run(&self, args: &[String]) -> Result<Output, CoreError> {
        Command::new(&self.program)
            .args(args)
            .output()
            .map_err(|source| CoreError::LaunchctlSpawn {
                program: self.program.clone(),
                source,
            })
    }

    /// Runs `launchctl bootstrap gui/<uid> <plist>`.
    pub fn bootstrap(&self, uid: u32, plist_path: &Path) -> Result<(), CoreError> {
        let args = bootstrap_args(uid, plist_path);
        let output = self.run(&args)?;
        if output.status.success() {
            return Ok(());
        }
        Err(failure(&args, &output))
    }

    /// Runs `launchctl bootout gui/<uid>/dev.wells.daemon`, treating "not loaded" as success.
    pub fn bootout(&self, uid: u32) -> Result<BootoutOutcome, CoreError> {
        let args = bootout_args(uid);
        let output = self.run(&args)?;
        if output.status.success() {
            return Ok(BootoutOutcome::Unloaded);
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        if is_not_loaded_bootout(output.status.code(), &stderr) {
            return Ok(BootoutOutcome::NotLoaded);
        }
        Err(failure(&args, &output))
    }
}

fn failure(args: &[String], output: &Output) -> CoreError {
    CoreError::LaunchctlFailed {
        command: args.join(" "),
        code: output.status.code(),
        stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    }
}

/// Writes `contents` to `path` atomically (temp file + rename) with `0644` permissions.
pub fn write_plist_atomically(path: &Path, contents: &str) -> Result<(), CoreError> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let tmp_path = path.with_extension(format!("plist.tmp.{}", std::process::id()));
    let write_result = write_temp_file(&tmp_path, contents).and_then(|()| {
        fs::rename(&tmp_path, path)?;
        Ok(())
    });
    if write_result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_result
}

fn write_temp_file(tmp_path: &Path, contents: &str) -> Result<(), CoreError> {
    let mut file = fs::File::create(tmp_path)?;
    file.write_all(contents.as_bytes())?;
    file.sync_all()?;
    fs::set_permissions(tmp_path, fs::Permissions::from_mode(PLIST_FILE_MODE))?;
    Ok(())
}

/// Summary of a completed `install-launchd`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallReport {
    /// Where the plist was written.
    pub plist_path: PathBuf,
    /// Outcome of the idempotent pre-install `bootout`.
    pub previous: BootoutOutcome,
}

/// Summary of a completed `uninstall-launchd`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UninstallReport {
    /// Plist path that was targeted.
    pub plist_path: PathBuf,
    /// Outcome of `bootout`.
    pub bootout: BootoutOutcome,
    /// Whether a plist file existed and was removed.
    pub plist_removed: bool,
}

/// Writes the plist, ensures the log dir exists, then runs `bootout` + `bootstrap` (idempotent).
pub fn install_launch_agent(
    launchctl: &Launchctl,
    uid: u32,
    plist_path: &Path,
    plist_xml: &str,
    log_dir: &Path,
) -> Result<InstallReport, CoreError> {
    fs::create_dir_all(log_dir)?;
    write_plist_atomically(plist_path, plist_xml)?;
    let previous = launchctl.bootout(uid)?;
    launchctl.bootstrap(uid, plist_path)?;
    Ok(InstallReport {
        plist_path: plist_path.to_path_buf(),
        previous,
    })
}

/// Runs `bootout` (not loaded is success) and removes the plist file if present.
pub fn uninstall_launch_agent(
    launchctl: &Launchctl,
    uid: u32,
    plist_path: &Path,
) -> Result<UninstallReport, CoreError> {
    let bootout = launchctl.bootout(uid)?;
    let plist_removed = match fs::remove_file(plist_path) {
        Ok(()) => true,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(err) => return Err(err.into()),
    };
    Ok(UninstallReport {
        plist_path: plist_path.to_path_buf(),
        bootout,
        plist_removed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_paths() -> RuntimePaths {
        RuntimePaths {
            socket_path: PathBuf::from("/tmp/wells-501/daemon.sock"),
            pid_path: PathBuf::from("/tmp/wells-501/daemon.pid"),
            state_dir: PathBuf::from("/Users/alice/Library/Application Support/wells"),
            log_dir: PathBuf::from("/Users/alice/Library/Logs/wells"),
        }
    }

    fn sample_env() -> LaunchdEnv {
        LaunchdEnv {
            path: "/opt/homebrew/bin:/usr/bin:/bin".to_owned(),
            locale: vec![("LANG".to_owned(), "en_US.UTF-8".to_owned())],
        }
    }

    fn sample_plist() -> String {
        render_plist(
            Path::new("/opt/wells/bin/wells"),
            &sample_paths(),
            &sample_env(),
        )
    }

    fn lookup<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    #[test]
    fn xml_escape_handles_all_five_special_characters() {
        assert_eq!(
            xml_escape(r#"a&b<c>d"e'f"#),
            "a&amp;b&lt;c&gt;d&quot;e&apos;f"
        );
    }

    #[test]
    fn xml_escape_preserves_plain_and_unicode_text() {
        assert_eq!(xml_escape(""), "");
        assert_eq!(xml_escape("/Users/日本/wells dir"), "/Users/日本/wells dir");
        assert_eq!(xml_escape("&&"), "&amp;&amp;");
        assert_eq!(xml_escape("&amp;"), "&amp;amp;");
    }

    #[test]
    fn plist_has_header_doctype_and_balanced_root() {
        let plist = sample_plist();
        assert!(plist.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"));
        assert!(plist.contains("<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\""));
        assert!(plist.contains("<plist version=\"1.0\">"));
        assert!(plist.ends_with("</dict>\n</plist>\n"));
        assert_eq!(
            plist.matches("<dict>").count(),
            plist.matches("</dict>").count()
        );
        assert_eq!(plist.matches("<array>").count(), 1);
        assert_eq!(plist.matches("</array>").count(), 1);
    }

    #[test]
    fn plist_contains_label() {
        assert!(
            sample_plist().contains("\t<key>Label</key>\n\t<string>dev.wells.daemon</string>\n")
        );
    }

    #[test]
    fn plist_program_arguments_are_in_exact_order() {
        let expected = concat!(
            "\t<key>ProgramArguments</key>\n\t<array>\n",
            "\t\t<string>/opt/wells/bin/wells</string>\n",
            "\t\t<string>server</string>\n",
            "\t\t<string>run</string>\n",
            "\t\t<string>--foreground</string>\n",
            "\t\t<string>--launchd</string>\n",
            "\t</array>\n",
        );
        assert!(sample_plist().contains(expected));
    }

    #[test]
    fn plist_run_at_load_keep_alive_and_process_type() {
        let plist = sample_plist();
        assert!(plist.contains("<key>RunAtLoad</key>\n\t<true/>"));
        assert!(plist.contains(
            "<key>KeepAlive</key>\n\t<dict>\n\t\t<key>SuccessfulExit</key>\n\t\t<false/>\n\t</dict>"
        ));
        assert!(plist.contains("<key>ProcessType</key>\n\t<string>Background</string>"));
    }

    #[test]
    fn plist_environment_variables_use_resolved_paths() {
        let plist = sample_plist();
        let expected = concat!(
            "\t<key>EnvironmentVariables</key>\n\t<dict>\n",
            "\t\t<key>LANG</key>\n\t\t<string>en_US.UTF-8</string>\n",
            "\t\t<key>PATH</key>\n\t\t<string>/opt/homebrew/bin:/usr/bin:/bin</string>\n",
            "\t\t<key>WELLS_LOG_DIR</key>\n\t\t<string>/Users/alice/Library/Logs/wells</string>\n",
            "\t\t<key>WELLS_SOCKET</key>\n\t\t<string>/tmp/wells-501/daemon.sock</string>\n",
            "\t\t<key>WELLS_STATE_DIR</key>\n",
            "\t\t<string>/Users/alice/Library/Application Support/wells</string>\n",
            "\t</dict>\n",
        );
        assert!(plist.contains(expected), "{plist}");
    }

    #[test]
    fn plist_stdout_and_stderr_point_at_daemon_log() {
        let plist = sample_plist();
        let log = "/Users/alice/Library/Logs/wells/daemon.log";
        assert!(plist.contains(&format!(
            "<key>StandardOutPath</key>\n\t<string>{log}</string>"
        )));
        assert!(plist.contains(&format!(
            "<key>StandardErrorPath</key>\n\t<string>{log}</string>"
        )));
    }

    #[test]
    fn plist_escapes_hostile_paths_everywhere() {
        let paths = RuntimePaths {
            socket_path: PathBuf::from("/tmp/a&b/d.sock"),
            pid_path: PathBuf::from("/tmp/a&b/daemon.pid"),
            state_dir: PathBuf::from("/tmp/<state>"),
            log_dir: PathBuf::from("/tmp/\"logs'"),
        };
        let env = LaunchdEnv {
            path: "/a&b:<bin>".to_owned(),
            locale: vec![("LC_ALL".to_owned(), "\"x'y\"".to_owned())],
        };
        let plist = render_plist(Path::new("/opt/we<ll>s & co/wells"), &paths, &env);
        assert!(plist.contains("<string>/a&amp;b:&lt;bin&gt;</string>"));
        assert!(plist.contains("<string>&quot;x&apos;y&quot;</string>"));
        assert!(plist.contains("<string>/opt/we&lt;ll&gt;s &amp; co/wells</string>"));
        assert!(plist.contains("<string>/tmp/a&amp;b/d.sock</string>"));
        assert!(plist.contains("<string>/tmp/&lt;state&gt;</string>"));
        assert!(plist.contains("<string>/tmp/&quot;logs&apos;/daemon.log</string>"));
        assert!(!plist.contains("a&b"));
        assert!(!plist.contains("<state>"));
    }

    #[test]
    fn launchd_env_captures_present_path_and_locale_vars() {
        let env = LaunchdEnv::from_lookup(lookup(&[
            ("PATH", "/custom/bin:/usr/bin"),
            ("LANG", "zh_TW.UTF-8"),
            ("LC_ALL", "C"),
            ("LC_CTYPE", "UTF-8"),
            ("HOME", "/Users/alice"),
        ]));
        assert_eq!(env.path, "/custom/bin:/usr/bin");
        assert_eq!(
            env.locale,
            vec![
                ("LANG".to_owned(), "zh_TW.UTF-8".to_owned()),
                ("LC_ALL".to_owned(), "C".to_owned()),
                ("LC_CTYPE".to_owned(), "UTF-8".to_owned()),
            ]
        );
    }

    #[test]
    fn launchd_env_falls_back_when_path_absent_or_blank() {
        let absent = LaunchdEnv::from_lookup(lookup(&[]));
        assert_eq!(absent.path, LAUNCHD_FALLBACK_PATH);
        assert!(absent.locale.is_empty());
        let blank = LaunchdEnv::from_lookup(lookup(&[("PATH", "  "), ("LANG", "")]));
        assert_eq!(blank.path, LAUNCHD_FALLBACK_PATH);
        assert!(blank.locale.is_empty());
        assert_eq!(
            LAUNCHD_FALLBACK_PATH,
            "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
        );
    }

    #[test]
    fn plist_writes_fallback_path_and_omits_unset_locale() {
        let env = LaunchdEnv::from_lookup(lookup(&[]));
        let plist = render_plist(Path::new("/w"), &sample_paths(), &env);
        assert!(plist.contains(&format!(
            "<key>PATH</key>\n\t\t<string>{LAUNCHD_FALLBACK_PATH}</string>"
        )));
        assert!(!plist.contains("<key>LANG</key>"));
        assert!(!plist.contains("<key>LC_ALL</key>"));
    }

    #[test]
    fn plist_is_deterministic() {
        assert_eq!(sample_plist(), sample_plist());
    }

    #[test]
    fn default_plist_path_lives_in_user_launch_agents() {
        assert_eq!(
            default_plist_path_for_home(Path::new("/Users/alice")),
            PathBuf::from("/Users/alice/Library/LaunchAgents/dev.wells.daemon.plist")
        );
    }

    #[test]
    fn default_plist_path_requires_non_blank_home() {
        let ok = default_plist_path_with_env(|k| (k == "HOME").then(|| "/Users/bob".to_owned()));
        assert_eq!(
            ok.expect("HOME set"),
            PathBuf::from("/Users/bob/Library/LaunchAgents/dev.wells.daemon.plist")
        );
        let unset = default_plist_path_with_env(|_| None);
        assert!(matches!(unset, Err(CoreError::HomeDirUnavailable)));
        let blank = default_plist_path_with_env(|_| Some("  ".to_owned()));
        assert!(matches!(blank, Err(CoreError::HomeDirUnavailable)));
    }

    #[test]
    fn launchctl_domain_and_service_targets() {
        assert_eq!(gui_domain(501), "gui/501");
        assert_eq!(service_target(501), "gui/501/dev.wells.daemon");
        assert_eq!(service_target(0), "gui/0/dev.wells.daemon");
    }

    #[test]
    fn bootstrap_and_bootout_argument_vectors() {
        assert_eq!(
            bootstrap_args(501, Path::new("/x/dev.wells.daemon.plist")),
            vec!["bootstrap", "gui/501", "/x/dev.wells.daemon.plist"]
        );
        assert_eq!(
            bootout_args(502),
            vec!["bootout", "gui/502/dev.wells.daemon"]
        );
    }

    #[test]
    fn not_loaded_bootout_classification() {
        assert!(is_not_loaded_bootout(Some(3), ""));
        assert!(is_not_loaded_bootout(Some(113), ""));
        assert!(is_not_loaded_bootout(
            Some(1),
            "Boot-out failed: 3: No such process"
        ));
        assert!(is_not_loaded_bootout(
            None,
            "Could not find service \"dev.wells.daemon\" in domain for uid: 501"
        ));
        assert!(!is_not_loaded_bootout(Some(1), "Operation not permitted"));
        assert!(!is_not_loaded_bootout(Some(5), "Input/output error"));
        assert!(!is_not_loaded_bootout(None, ""));
    }

    #[test]
    fn launchctl_program_resolution_prefers_non_blank_override() {
        assert_eq!(
            launchctl_program_with_env(|_| None),
            PathBuf::from("/bin/launchctl")
        );
        assert_eq!(
            launchctl_program_with_env(|_| Some(" ".to_owned())),
            PathBuf::from("/bin/launchctl")
        );
        assert_eq!(
            launchctl_program_with_env(|k| {
                (k == ENV_WELLS_LAUNCHCTL).then(|| "/tmp/stub".to_owned())
            }),
            PathBuf::from("/tmp/stub")
        );
    }

    #[test]
    fn launchctl_spawn_failure_reports_program() {
        let launchctl = Launchctl::with_program("/nonexistent/wells-launchctl-stub");
        let err = launchctl
            .bootout(501)
            .expect_err("missing program must fail");
        match err {
            CoreError::LaunchctlSpawn { program, .. } => {
                assert_eq!(program, PathBuf::from("/nonexistent/wells-launchctl-stub"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn launchctl_failed_error_message_is_readable() {
        let err = CoreError::LaunchctlFailed {
            command: "bootstrap gui/501 /x.plist".to_owned(),
            code: Some(5),
            stderr: "Bootstrap failed: 5: Input/output error".to_owned(),
        };
        assert_eq!(
            err.to_string(),
            "`launchctl bootstrap gui/501 /x.plist` failed (exit code 5): \
             Bootstrap failed: 5: Input/output error"
        );
    }
}
