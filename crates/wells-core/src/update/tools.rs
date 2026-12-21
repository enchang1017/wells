//! External macOS tools used by updates: `curl`, `ditto` and `codesign`.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::jira::{ToolError, ToolOutput, run_tool};

pub const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
pub const TOOL_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_ARCHIVE_BYTES: u64 = 1024 * 1024 * 1024;
const OUTPUT_MAX_BYTES: usize = 256 * 1024;
const MAX_REDIRECTS: u32 = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateTools {
    pub search_path: String,
    pub timeout: Duration,
}

impl Default for UpdateTools {
    fn default() -> Self {
        Self {
            search_path: std::env::var("PATH").unwrap_or_default(),
            timeout: TOOL_TIMEOUT,
        }
    }
}

impl UpdateTools {
    #[must_use]
    pub fn find(&self, name: &str) -> Option<PathBuf> {
        std::env::split_paths(&self.search_path)
            .filter(|dir| dir.is_absolute())
            .chain([PathBuf::from("/usr/bin")])
            .map(|dir| dir.join(name))
            .find(|candidate| candidate.is_file())
    }

    pub fn run(&self, name: &str, args: &[&OsStr]) -> Result<ToolOutput, String> {
        let program = self
            .find(name)
            .ok_or_else(|| format!("`{name}` is not on PATH"))?;
        self.run_program(&program, args, self.timeout)
    }

    pub fn run_program(
        &self,
        program: &Path,
        args: &[&OsStr],
        timeout: Duration,
    ) -> Result<ToolOutput, String> {
        let mut command = Command::new(program);
        command
            .args(args)
            .env("PATH", &self.search_path)
            .env("NO_COLOR", "1");
        match run_tool(command, None, timeout, OUTPUT_MAX_BYTES) {
            Ok(out) => Ok(out),
            Err(ToolError::NotFound) => Err(format!("{} was not found", program.display())),
            Err(ToolError::TimedOut(limit)) => Err(format!(
                "{} did not finish within {}s",
                program.display(),
                limit.as_secs()
            )),
            Err(ToolError::Failed(message)) => Err(message),
        }
    }

    pub fn run_ok(&self, name: &str, args: &[&OsStr]) -> Result<ToolOutput, String> {
        let out = self.run(name, args)?;
        if out.status.success() {
            Ok(out)
        } else {
            Err(format!("{name}: {}", out.first_error_line()))
        }
    }

    /// Downloads `url` to `dest` with `curl`, following redirects only over https.
    pub fn download(&self, url: &str, dest: &Path) -> Result<(), String> {
        let program = self
            .find("curl")
            .ok_or_else(|| "`curl` is not on PATH".to_owned())?;
        let args = download_args(url, dest);
        let args: Vec<&OsStr> = args.iter().map(OsString::as_os_str).collect();
        let out = self.run_program(&program, &args, DOWNLOAD_TIMEOUT + Duration::from_secs(5))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!(
                "download of {url} failed: {}",
                out.first_error_line()
            ))
        }
    }

    pub fn unzip(&self, archive: &Path, dest: &Path) -> Result<(), String> {
        self.run_ok(
            "ditto",
            &[
                "-x".as_ref(),
                "-k".as_ref(),
                archive.as_os_str(),
                dest.as_os_str(),
            ],
        )
        .map(drop)
    }

    pub fn copy_tree(&self, src: &Path, dest: &Path) -> Result<(), String> {
        self.run_ok("ditto", &[src.as_os_str(), dest.as_os_str()])
            .map(drop)
    }
}

/// `curl` arguments: the first request may be https or loopback http (already validated),
/// every redirect must stay on https, as GitHub release downloads do.
#[must_use]
pub fn download_args(url: &str, dest: &Path) -> Vec<OsString> {
    let max_time = DOWNLOAD_TIMEOUT.as_secs().to_string();
    let max_size = MAX_ARCHIVE_BYTES.to_string();
    let max_redirs = MAX_REDIRECTS.to_string();
    let flags = [
        "--disable",
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--max-redirs",
        &max_redirs,
        "--proto",
        "=https,http",
        "--proto-redir",
        "=https",
        "--max-time",
        &max_time,
        "--max-filesize",
        &max_size,
        "--output",
    ];
    flags
        .iter()
        .map(OsString::from)
        .chain([dest.as_os_str().to_owned(), OsString::from(url)])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value_after<'a>(args: &'a [OsString], flag: &str) -> Option<&'a OsStr> {
        args.iter()
            .position(|arg| arg == flag)
            .and_then(|at| args.get(at + 1))
            .map(OsString::as_os_str)
    }

    #[test]
    fn downloads_follow_redirects_only_over_https() {
        let url = "https://github.com/o/r/releases/latest/download/wells-update.json";
        let args = download_args(url, Path::new("/tmp/w-x/manifest.json"));
        assert!(args.iter().any(|arg| arg == "--location"));
        assert!(args.iter().any(|arg| arg == "--fail"));
        assert_eq!(
            value_after(&args, "--proto-redir"),
            Some(OsStr::new("=https"))
        );
        assert_eq!(
            value_after(&args, "--proto"),
            Some(OsStr::new("=https,http"))
        );
        assert_eq!(value_after(&args, "--max-redirs"), Some(OsStr::new("10")));
        assert_eq!(
            value_after(&args, "--output"),
            Some(OsStr::new("/tmp/w-x/manifest.json"))
        );
        assert_eq!(args.last().map(OsString::as_os_str), Some(OsStr::new(url)));
    }
}
