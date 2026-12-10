use std::path::Path;
use std::process::Output;

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::sandbox::TestSandbox;

impl TestSandbox {
    /// Runs the `wells` binary at `bin` with this sandbox's isolated environment.
    pub fn run_wells(&self, bin: impl AsRef<Path>, args: &[&str]) -> Result<Output> {
        self.command(bin.as_ref())
            .args(args)
            .output()
            .with_context(|| format!("failed to run wells {}", args.join(" ")))
    }

    /// Runs `wells` and fails with captured stdout/stderr unless it exits successfully.
    pub fn run_wells_ok(&self, bin: impl AsRef<Path>, args: &[&str]) -> Result<Output> {
        let output = self.run_wells(bin, args)?;
        if !output.status.success() {
            bail!(
                "wells {} failed ({}): stdout={} stderr={}",
                args.join(" "),
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        Ok(output)
    }

    /// Starts the sandboxed daemon via `wells server start --json`, tracks its process group
    /// for leak checks, and returns its PID.
    pub fn start_wells_daemon(&mut self, bin: impl AsRef<Path>) -> Result<u32> {
        let output = self.run_wells_ok(bin, &["server", "start", "--json"])?;
        let status: Value =
            serde_json::from_slice(&output.stdout).context("server start JSON output")?;
        let pid = status["pid"]
            .as_u64()
            .context("server start JSON missing pid")? as u32;
        self.track_pgid(pid);
        Ok(pid)
    }

    /// Stops the sandboxed daemon via `wells server stop --json` and asserts zero leaks.
    pub fn stop_wells_daemon(&mut self, bin: impl AsRef<Path>) -> Result<()> {
        self.run_wells_ok(bin, &["server", "stop", "--json"])?;
        self.assert_no_leaks()
    }
}
