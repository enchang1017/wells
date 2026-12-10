//! Deterministic macOS-first testing harness for `wells`.
//!
//! Provides:
//! - [`TestSandbox`]: Isolated short-path temp dir, Unix socket path (< 104 bytes), env map, and auto-cleanup.
//! - [`ProcessGuard`]: Tracks child PIDs/process groups and verifies zero leaked orphans on teardown.
//! - [`MockAgentFactory`]: Generates deterministic OSC 7501, probe, interactive, stubborn, and no-TTY hook agents.
//! - [`PtyTestDriver`]: Drives real macOS PTYs (`portable-pty`) with resize, raw keystrokes, `Ctrl+\`, and output waits.
//! - [`RawSocketClient`]: Async NDJSON / JSON-RPC 2.0 Unix socket client with strict timeouts.
//! - [`RecordingStub`]: Executable shell stub that records argv and returns scripted exit codes.
//! - [`asserts`]: Async polling and macOS socket path assertions.

pub mod asserts;
pub mod mock_agents;
pub mod process;
pub mod pty_driver;
pub mod sandbox;
pub mod socket_client;
pub mod stub_exec;

pub use asserts::{MACOS_SUN_PATH_LIMIT, assert_valid_macos_socket_path, wait_until};
pub use mock_agents::{MockAgentFactory, OscStep, OscTerminator};
pub use process::{ProcessGuard, is_process_alive, kill_process_group};
pub use pty_driver::PtyTestDriver;
pub use sandbox::TestSandbox;
pub use socket_client::RawSocketClient;
pub use stub_exec::{RecordingStub, StubRule};
