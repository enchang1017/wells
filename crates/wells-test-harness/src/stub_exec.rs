use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

const STUB_FILE_MODE: u32 = 0o755;
const ARG_SEPARATOR: char = '\t';

/// Scripted response returned when the stub's first argument equals `first_arg`.
#[derive(Debug, Clone)]
pub struct StubRule {
    pub first_arg: String,
    pub exit_code: i32,
    pub stderr: String,
}

impl StubRule {
    pub fn new(first_arg: impl Into<String>, exit_code: i32, stderr: impl Into<String>) -> Self {
        Self {
            first_arg: first_arg.into(),
            exit_code,
            stderr: stderr.into(),
        }
    }
}

/// Executable shell stub that appends each invocation's argv to a log file.
///
/// Each invocation is one line with arguments separated by a tab. Matching [`StubRule`]s
/// make the stub print to stderr and exit with the scripted code; otherwise it exits `0`.
#[derive(Debug, Clone)]
pub struct RecordingStub {
    path: PathBuf,
    log_path: PathBuf,
}

impl RecordingStub {
    /// Writes an executable stub named `name` into `dir`.
    pub fn create(dir: &Path, name: &str, rules: &[StubRule]) -> Result<Self> {
        let path = dir.join(name);
        let log_path = dir.join(format!("{name}.calls"));
        fs::write(&path, render_script(&log_path, rules))
            .with_context(|| format!("failed to write stub {:?}", path))?;
        fs::set_permissions(&path, fs::Permissions::from_mode(STUB_FILE_MODE))
            .with_context(|| format!("failed to chmod stub {:?}", path))?;
        Ok(Self { path, log_path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn log_path(&self) -> &Path {
        &self.log_path
    }

    /// Returns recorded invocations in call order (empty if never invoked).
    pub fn invocations(&self) -> Result<Vec<Vec<String>>> {
        match fs::read_to_string(&self.log_path) {
            Ok(raw) => Ok(raw.lines().map(parse_invocation).collect()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(err) => Err(err).with_context(|| format!("failed to read {:?}", self.log_path)),
        }
    }
}

fn parse_invocation(line: &str) -> Vec<String> {
    line.split(ARG_SEPARATOR)
        .filter(|arg| !arg.is_empty())
        .map(str::to_owned)
        .collect()
}

fn shell_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', r"'\''"))
}

fn render_script(log_path: &Path, rules: &[StubRule]) -> String {
    let log = shell_quote(&log_path.to_string_lossy());
    let cases: String = rules
        .iter()
        .map(|rule| {
            format!(
                "  {}) printf '%s\\n' {} >&2; exit {} ;;\n",
                shell_quote(&rule.first_arg),
                shell_quote(&rule.stderr),
                rule.exit_code
            )
        })
        .collect();
    format!(
        "#!/bin/sh\nprintf '%s\\t' \"$@\" >> {log}\nprintf '\\n' >> {log}\ncase \"$1\" in\n{cases}esac\nexit 0\n"
    )
}

/// Writes an executable `/bin/sh` script named `name` into `dir` and returns its path.
///
/// Used to put fake CLIs (`gh`, `glab`, editors, `open`) first on a test `PATH`.
pub fn write_script(dir: &Path, name: &str, body: &str) -> Result<PathBuf> {
    fs::create_dir_all(dir).with_context(|| format!("failed to create {:?}", dir))?;
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n"))
        .with_context(|| format!("failed to write script {:?}", path))?;
    fs::set_permissions(&path, fs::Permissions::from_mode(STUB_FILE_MODE))
        .with_context(|| format!("failed to chmod script {:?}", path))?;
    Ok(path)
}
