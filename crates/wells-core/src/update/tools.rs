//! External macOS tools used by updates: `curl`, `ditto` and `codesign`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::jira::{ToolError, ToolOutput, run_tool};

pub const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
pub const TOOL_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_ARCHIVE_BYTES: u64 = 1024 * 1024 * 1024;
const OUTPUT_MAX_BYTES: usize = 256 * 1024;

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

    pub fn run(&self, name: &str, args: &[&std::ffi::OsStr]) -> Result<ToolOutput, String> {
        let program = self
            .find(name)
            .ok_or_else(|| format!("`{name}` is not on PATH"))?;
        self.run_program(&program, args, self.timeout)
    }

    pub fn run_program(
        &self,
        program: &Path,
        args: &[&std::ffi::OsStr],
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

    pub fn run_ok(&self, name: &str, args: &[&std::ffi::OsStr]) -> Result<ToolOutput, String> {
        let out = self.run(name, args)?;
        if out.status.success() {
            Ok(out)
        } else {
            Err(format!("{name}: {}", out.first_error_line()))
        }
    }

    /// Downloads `url` to `dest` with `curl`, refusing redirects to anything but https.
    pub fn download(&self, url: &str, dest: &Path) -> Result<(), String> {
        let program = self
            .find("curl")
            .ok_or_else(|| "`curl` is not on PATH".to_owned())?;
        let max_time = DOWNLOAD_TIMEOUT.as_secs().to_string();
        let max_size = MAX_ARCHIVE_BYTES.to_string();
        let flags = [
            "--disable",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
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
        let args: Vec<&std::ffi::OsStr> = flags
            .iter()
            .map(std::ffi::OsStr::new)
            .chain([dest.as_os_str(), std::ffi::OsStr::new(url)])
            .collect();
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
