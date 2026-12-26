//! Deterministic macOS-first testing harness for `wells`.
//!
//! Provides:
//! - [`TestSandbox`]: Isolated short-path temp dir, Unix socket path (< 104 bytes), env map, and auto-cleanup.
//! - [`ProcessGuard`]: Tracks child PIDs/process groups and verifies zero leaked orphans on teardown.
//! - [`MockAgentFactory`]: Generates deterministic OSC 7501, probe, interactive, stubborn, and no-TTY hook agents.
//! - [`PtyTestDriver`]: Drives real macOS PTYs (`portable-pty`) with resize, raw keystrokes, `Ctrl+\`, and output waits.
//! - [`RawSocketClient`]: Async NDJSON / JSON-RPC 2.0 Unix socket client with strict timeouts.
//! - [`RecordingStub`]: Executable shell stub that records argv and returns scripted exit codes.
//! - [`MockDaemon`]: Scripted NDJSON JSON-RPC daemon on a real Unix socket (e.g., version skew).
//! - `TestSandbox::{run_wells, start_wells_daemon, stop_wells_daemon}`: shared CLI/daemon setup.
//! - [`FakeApp`] / [`FakeRelease`]: fake `Wells.app` bundles, release feeds and `codesign`.
//! - [`FakeHttpServer`] / [`FakeJira`]: loopback HTTP and a stateful fake Jira site; [`write_fake_security`].
//! - [`FakeSsh`]: fake `ssh` that records argv and runs the remote command locally (F78).
//! - [`FakeDevTools`]: fake `kubectl`, `docker`, `lsof` and `open` that record argv (F57).
//! - [`provider_fixtures`]: synthetic Claude Code and Codex transcripts for provider history.
//! - [`asserts`]: Async polling and macOS socket path assertions.

pub mod asserts;
mod daemon_cli;
pub mod fake_app;
pub mod fake_devtools;
pub mod fake_http;
pub mod fake_jira;
pub mod fake_ssh;
pub mod mcp_client;
pub mod mock_agents;
pub mod mock_daemon;
pub mod process;
pub mod provider_fixtures;
pub mod pty_driver;
pub mod sandbox;
pub mod socket_client;
pub mod stub_exec;

pub use asserts::{
    MACOS_SUN_PATH_LIMIT, assert_valid_macos_socket_path, wait_for_file, wait_until,
    wait_until_blocking,
};
pub use fake_app::{FakeApp, FakeRelease, installed_version, write_fake_codesign};
pub use fake_devtools::{FAKE_SECRET, FAKE_TOKEN, FakeDevTools};
pub use fake_http::{FakeHttpServer, FakeResponse, RecordedRequest, percent_decode};
pub use fake_jira::{FAKE_JIRA_ME, FAKE_JIRA_TOKEN, FakeJira, JiraKnobs, write_fake_security};
pub use fake_ssh::FakeSsh;
pub use mcp_client::McpClient;
pub use mock_agents::{MockAgentFactory, OscStep, OscTerminator};
pub use mock_daemon::MockDaemon;
pub use process::{ProcessGuard, is_process_alive, kill_process_group};
pub use provider_fixtures::{FixtureSession, write_claude_session, write_codex_session};
pub use pty_driver::PtyTestDriver;
pub use sandbox::{GIT_REPO_ENV, TestSandbox};
pub use socket_client::RawSocketClient;
pub use stub_exec::{RecordingStub, StubRule, write_script};
