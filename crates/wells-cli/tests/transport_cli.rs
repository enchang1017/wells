use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use wells_core::{
    ENV_WELLS_SSH_BIN, ExecRequest, Frame, TRANSPORT_EXIT_CODE_CANCELLED,
    TRANSPORT_EXIT_CODE_DISCONNECTED, TRANSPORT_EXIT_CODE_PROTOCOL_ERROR,
    TRANSPORT_EXIT_CODE_TIMEOUT, TRANSPORT_EXIT_CODE_VERSION_MISMATCH, TRANSPORT_PROTOCOL_VERSION,
    TransportHello, encode_frame, sha256_hex,
};
use wells_test_harness::{TestSandbox, is_process_alive, wait_until};

fn wells_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wells"))
}

fn write_executable(dir: &Path, name: &str, content: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, content).expect("write helper script");
    let mut perms = fs::metadata(&path).expect("stat helper").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).expect("chmod +x helper");
    path
}

fn read_pid_pair(path: &Path) -> Option<(u32, u32)> {
    let text = fs::read_to_string(path).ok()?;
    let mut parts = text.split_whitespace();
    let p1: u32 = parts.next()?.parse().ok()?;
    let p2: u32 = parts.next()?.parse().ok()?;
    Some((p1, p2))
}

#[test]
fn exec_preserves_binary_stdin_stdout_stderr_exit_code_and_no_pty_across_modes() {
    let sandbox = TestSandbox::new().expect("create TestSandbox");
    let work_dir = sandbox.root_dir().join("workdir");
    fs::create_dir_all(&work_dir).expect("create workdir");

    // Child script asserts stdin/stdout/stderr are NOT TTYs, checks cwd & env,
    // echoes exact binary stdin to stdout, writes binary+UTF8 marker to stderr, and exits 42.
    let probe_script = write_executable(
        sandbox.root_dir(),
        "no_pty_probe.py",
        r#"#!/usr/bin/env python3
import os, sys

assert not sys.stdin.isatty(), "stdin must not be a PTY"
assert not sys.stdout.isatty(), "stdout must not be a PTY"
assert not sys.stderr.isatty(), "stderr must not be a PTY"
assert os.environ.get("F45_TEST_ENV") == "exact-value", f"bad env: {os.environ.get('F45_TEST_ENV')}"
assert os.path.realpath(os.getcwd()) == os.path.realpath(sys.argv[1]), f"bad cwd: {os.getcwd()}"

data = sys.stdin.buffer.read()
sys.stdout.buffer.write(data)
sys.stdout.buffer.flush()
sys.stderr.buffer.write(b"STDERR:\x00\xff\xfe:utf8=\xe4\xb8\xad\xe6\x96\x87\n")
sys.stderr.buffer.flush()
sys.exit(42)
"#,
    );

    // Payload with NUL bytes, invalid UTF-8 bytes, CRLF, LF, and CJK UTF-8.
    let binary_input: Vec<u8> =
        b"\x00\x01\x02hello\r\nworld\n\x80\xfe\xff\x00\xe6\xb8\xac\xe8\xa9\xa6".to_vec();
    let expected_stderr: Vec<u8> = b"STDERR:\x00\xff\xfe:utf8=\xe4\xb8\xad\xe6\x96\x87\n".to_vec();

    // 1. Local `wells exec`
    {
        let mut child = sandbox
            .command(wells_bin())
            .args([
                "exec",
                "--cwd",
                work_dir.to_str().unwrap(),
                "--env",
                "F45_TEST_ENV=exact-value",
                "--",
                "python3",
                probe_script.to_str().unwrap(),
                work_dir.to_str().unwrap(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn local wells exec");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(&binary_input)
            .expect("write local stdin");
        let output = child.wait_with_output().expect("wait local wells exec");
        assert_eq!(output.status.code(), Some(42));
        assert_eq!(output.stdout, binary_input);
        assert_eq!(output.stderr, expected_stderr);
    }

    // 2. Trusted `--transport-cmd` pointing at `wells transport stdio`
    {
        let mut child = sandbox
            .command(wells_bin())
            .args([
                "exec",
                "--transport-cmd",
                wells_bin().to_str().unwrap(),
                "--transport-cmd",
                "transport",
                "--transport-cmd",
                "stdio",
                "--cwd",
                work_dir.to_str().unwrap(),
                "--env",
                "F45_TEST_ENV=exact-value",
                "--",
                "python3",
                probe_script.to_str().unwrap(),
                work_dir.to_str().unwrap(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn transport-cmd wells exec");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(&binary_input)
            .expect("write transport stdin");
        let output = child.wait_with_output().expect("wait transport wells exec");
        assert_eq!(output.status.code(), Some(42));
        assert_eq!(output.stdout, binary_input);
        assert_eq!(output.stderr, expected_stderr);
    }

    // 3. Registered machine via `wells machine add --transport-cmd ...` -> `wells exec --machine box`
    {
        let add_out = sandbox
            .command(wells_bin())
            .args([
                "machine",
                "add",
                "dev@box.internal",
                "--name",
                "box",
                "--transport-cmd",
                wells_bin().to_str().unwrap(),
                "--transport-cmd",
                "transport",
                "--transport-cmd",
                "stdio",
                "--json",
            ])
            .output()
            .expect("run wells machine add --transport-cmd");
        assert!(
            add_out.status.success(),
            "machine add failed: stderr={}",
            String::from_utf8_lossy(&add_out.stderr)
        );
        let add_json: Value = serde_json::from_slice(&add_out.stdout).expect("machine add JSON");
        assert_eq!(
            add_json["machine"]["transport_command"][1].as_str(),
            Some("transport")
        );

        let mut child = sandbox
            .command(wells_bin())
            .args([
                "exec",
                "--machine",
                "box",
                "--cwd",
                work_dir.to_str().unwrap(),
                "--env",
                "F45_TEST_ENV=exact-value",
                "--",
                "python3",
                probe_script.to_str().unwrap(),
                work_dir.to_str().unwrap(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn machine wells exec");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(&binary_input)
            .expect("write machine stdin");
        let output = child.wait_with_output().expect("wait machine wells exec");
        assert_eq!(output.status.code(), Some(42));
        assert_eq!(output.stdout, binary_input);
        assert_eq!(output.stderr, expected_stderr);
    }

    // 4. Default SSH `-T` fallback on a machine without `transport_command` (via offline stub `ssh`)
    {
        let mock_ssh = write_executable(
            sandbox.root_dir(),
            "mock_ssh_transport.py",
            r#"#!/usr/bin/env python3
import os, sys

args = sys.argv[1:]
assert "-T" in args, f"SSH transport must pass -T (no PTY), got: {args}"
assert "StrictHostKeyChecking=yes" in args, f"must enforce host key checking, got: {args}"
sep = args.index("--")
remote = args[sep + 2:]
assert remote == ["wells", "transport", "stdio"], f"unexpected remote command: {remote}"

wells_exe = os.environ["TEST_WELLS_BIN"]
os.execv(wells_exe, [wells_exe, "transport", "stdio"])
"#,
        );

        let add_ssh = sandbox
            .command(wells_bin())
            .args(["machine", "add", "dev@sshbox.internal", "--name", "sshbox"])
            .output()
            .expect("add sshbox machine");
        assert!(add_ssh.status.success());

        let json_out = sandbox
            .command(wells_bin())
            .env(ENV_WELLS_SSH_BIN, &mock_ssh)
            .env("TEST_WELLS_BIN", wells_bin())
            .args([
                "exec",
                "--machine",
                "sshbox",
                "--json",
                "--",
                "python3",
                "-c",
                "import sys; sys.stdout.write('ok-out'); sys.stderr.write('ok-err'); sys.exit(7)",
            ])
            .output()
            .expect("exec --machine sshbox --json");
        assert_eq!(json_out.status.code(), Some(7));
        let report: Value = serde_json::from_slice(&json_out.stdout).expect("exec JSON report");
        assert_eq!(report["ok"], false);
        assert_eq!(report["mode"], "machine");
        assert_eq!(report["machine"], "sshbox");
        assert_eq!(report["exit_code"], 7);
        assert_eq!(report["stdout"], "ok-out");
        assert_eq!(report["stderr"], "ok-err");
    }
}

#[test]
fn exec_streams_multi_megabyte_bidirectional_payload_without_deadlock() {
    let sandbox = TestSandbox::new().expect("create TestSandbox");

    // 6 MiB deterministic binary payload (contains NUL, 0xFF, non-UTF8, newlines).
    let payload_len: usize = 6 * 1024 * 1024;
    let mut payload = Vec::with_capacity(payload_len);
    let mut x: u32 = 0x1234_5678;
    for _ in 0..payload_len {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        payload.push((x >> 24) as u8);
    }
    let expected_stdout_sha = sha256_hex(&payload);

    // Concurrent remote echo: reads stdin in 64 KiB chunks, echoes every chunk to stdout AND
    // emits 16 KiB of deterministic stderr per 64 KiB stdin chunk (~1.5 MiB stderr simultaneously).
    let echo_script = write_executable(
        sandbox.root_dir(),
        "big_bidi.py",
        r#"#!/usr/bin/env python3
import sys

err_block = (b"ERR-CHUNK-0123456789ABCDEF\x00\xff" * 600)[:16384]
assert len(err_block) == 16384
total_in = 0
chunks = 0
while True:
    chunk = sys.stdin.buffer.read(65536)
    if not chunk:
        break
    total_in += len(chunk)
    chunks += 1
    sys.stdout.buffer.write(chunk)
    sys.stderr.buffer.write(err_block)

sys.stdout.buffer.flush()
sys.stderr.buffer.flush()
"#,
    );

    let mut child = sandbox
        .command(wells_bin())
        .args([
            "exec",
            "--transport-cmd",
            wells_bin().to_str().unwrap(),
            "--transport-cmd",
            "transport",
            "--transport-cmd",
            "stdio",
            "--timeout-ms",
            "30000",
            "--",
            "python3",
            echo_script.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn big payload wells exec");

    let mut child_stdin = child.stdin.take().unwrap();
    let mut child_stdout = child.stdout.take().unwrap();
    let mut child_stderr = child.stderr.take().unwrap();

    let payload_for_writer = payload;
    let writer_thread = std::thread::spawn(move || {
        child_stdin
            .write_all(&payload_for_writer)
            .expect("write 6 MiB to wells exec stdin");
        child_stdin.flush().expect("flush stdin");
        drop(child_stdin);
    });

    let stdout_thread = std::thread::spawn(move || {
        let mut out = Vec::with_capacity(payload_len);
        child_stdout
            .read_to_end(&mut out)
            .expect("read 6 MiB stdout");
        out
    });

    let stderr_thread = std::thread::spawn(move || {
        let mut err = Vec::new();
        child_stderr
            .read_to_end(&mut err)
            .expect("read concurrent stderr");
        err
    });

    let status = child.wait().expect("wait big payload exec");
    writer_thread.join().expect("join writer");
    let got_stdout = stdout_thread.join().expect("join stdout");
    let got_stderr = stderr_thread.join().expect("join stderr");

    assert!(
        status.success(),
        "expected exit 0, got {:?}; stderr_len={}",
        status.code(),
        got_stderr.len()
    );
    assert_eq!(got_stdout.len(), payload_len);
    assert_eq!(sha256_hex(&got_stdout), expected_stdout_sha);
    // At least 1 MiB of concurrent stderr streamed cleanly without deadlock, every 16 KiB block intact.
    assert!(
        got_stderr.len() >= 1024 * 1024,
        "expected >= 1 MiB concurrent stderr, got {} bytes",
        got_stderr.len()
    );
    assert_eq!(got_stderr.len() % 16384, 0);
    let expected_err_block: Vec<u8> = b"ERR-CHUNK-0123456789ABCDEF\x00\xff"
        .repeat(600)
        .into_iter()
        .take(16384)
        .collect();
    let (blocks, remainder) = got_stderr.as_chunks::<16384>();
    assert!(remainder.is_empty());
    for block in blocks {
        assert_eq!(block.as_slice(), expected_err_block.as_slice());
    }
}

#[tokio::test]
async fn exec_cancellation_and_timeout_terminate_stubborn_process_tree_with_zero_orphans() {
    let sandbox = TestSandbox::new().expect("create TestSandbox");
    let pid_file = sandbox.root_dir().join("stubborn.pids");

    // Stubborn child ignores SIGTERM and spawns a grandchild that also ignores SIGTERM.
    let stubborn_script = write_executable(
        sandbox.root_dir(),
        "stubborn_tree.py",
        r#"#!/usr/bin/env python3
import os, signal, subprocess, sys, time

signal.signal(signal.SIGTERM, signal.SIG_IGN)
grandchild = subprocess.Popen(
    ["python3", "-c", "import signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); time.sleep(60)"]
)
pid_file = sys.argv[1]
tmp = f"{pid_file}.{os.getpid()}.tmp"
with open(tmp, "w", encoding="utf-8") as fh:
    fh.write(f"{os.getpid()} {grandchild.pid}\n")
os.replace(tmp, pid_file)

while True:
    time.sleep(0.2)
"#,
    );

    // 1. Explicit SIGINT cancellation after both child and grandchild are confirmed alive.
    let mut cmd = sandbox.command(wells_bin());
    cmd.args([
        "exec",
        "--transport-cmd",
        wells_bin().to_str().unwrap(),
        "--transport-cmd",
        "transport",
        "--transport-cmd",
        "stdio",
        "--",
        "python3",
        stubborn_script.to_str().unwrap(),
        pid_file.to_str().unwrap(),
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .process_group(0);

    let mut exec_child = cmd.spawn().expect("spawn cancellable wells exec");
    let exec_pid = exec_child.id();

    let (remote_pid, grandchild_pid) = wait_until(
        Duration::from_secs(5),
        Duration::from_millis(20),
        "stubborn child and grandchild alive",
        || {
            let pid_file = pid_file.clone();
            async move {
                let pair = read_pid_pair(&pid_file)?;
                if is_process_alive(pair.0) && is_process_alive(pair.1) {
                    Some(pair)
                } else {
                    None
                }
            }
        },
    )
    .await
    .expect("stubborn child and grandchild should start");

    // Send SIGINT directly to `wells exec` to trigger cooperative transport Cancel -> remote killpg.
    let rc = unsafe { libc::kill(exec_pid as libc::pid_t, libc::SIGINT) };
    assert_eq!(rc, 0, "send SIGINT to wells exec");

    let start = Instant::now();
    let status = tokio::task::spawn_blocking(move || exec_child.wait().expect("wait exec"))
        .await
        .expect("join wait");
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "cancellation took too long: {:?}",
        start.elapsed()
    );
    assert_eq!(
        status.code(),
        Some(i32::from(TRANSPORT_EXIT_CODE_CANCELLED))
    );

    // Verify ZERO orphan processes remain on the remote side.
    wait_until(
        Duration::from_secs(3),
        Duration::from_millis(20),
        "stubborn child and grandchild terminated",
        || async move {
            if !is_process_alive(remote_pid) && !is_process_alive(grandchild_pid) {
                Some(())
            } else {
                None
            }
        },
    )
    .await
    .expect("both stubborn child and grandchild must be terminated after cancel");

    // 2. Timeout cancellation (`--timeout-ms`)
    let start_to = Instant::now();
    let to_out = sandbox
        .command(wells_bin())
        .args([
            "exec",
            "--transport-cmd",
            wells_bin().to_str().unwrap(),
            "--transport-cmd",
            "transport",
            "--transport-cmd",
            "stdio",
            "--timeout-ms",
            "350",
            "--json",
            "--",
            "python3",
            "-c",
            "import signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); time.sleep(30)",
        ])
        .output()
        .expect("run timeout wells exec");
    assert!(
        start_to.elapsed() < Duration::from_secs(5),
        "timeout cancellation took too long: {:?}",
        start_to.elapsed()
    );
    assert_eq!(
        to_out.status.code(),
        Some(i32::from(TRANSPORT_EXIT_CODE_TIMEOUT))
    );
    let to_json: Value = serde_json::from_slice(&to_out.stdout).expect("timeout JSON");
    assert_eq!(to_json["timed_out"], true);
    assert_eq!(to_json["ok"], false);
}

#[test]
fn exec_rejects_version_mismatch_and_non_protocol_banner_before_running_command() {
    let sandbox = TestSandbox::new().expect("create TestSandbox");
    let sentinel = sandbox.root_dir().join("should_never_exist");

    // Mock remote transport speaking WLTR wire framing but returning major version 2.0.0.
    let mock_mismatch = write_executable(
        sandbox.root_dir(),
        "mock_version_mismatch.py",
        r#"#!/usr/bin/env python3
import json, os, struct, sys

MAGIC = b"WLTR"

def read_frame():
    hdr = sys.stdin.buffer.read(9)
    if len(hdr) < 9:
        return None
    assert hdr[:4] == MAGIC
    tag = hdr[4]
    length = struct.unpack(">I", hdr[5:9])[0]
    payload = sys.stdin.buffer.read(length)
    return tag, payload

def write_frame(tag, payload):
    sys.stdout.buffer.write(MAGIC + bytes([tag]) + struct.pack(">I", len(payload)) + payload)
    sys.stdout.buffer.flush()

frame = read_frame()
assert frame is not None and frame[0] == 0x01, f"expected Hello, got {frame}"

compat_flag = os.environ.get("MOCK_ACK_COMPAT", "false") == "true"
remote_ver = os.environ.get("MOCK_REMOTE_VER", "2.0.0")
ack = json.dumps({
    "protocol_version": remote_ver,
    "binary_version": "9.9.9",
    "compatible": compat_flag,
    "message": "incompatible major protocol version" if not compat_flag else None,
}).encode("utf-8")
write_frame(0x02, ack)

# If client erroneously proceeds to send ExecStart, create sentinel!
nxt = read_frame()
if nxt is not None and nxt[0] == 0x03:
    with open(os.environ["SENTINEL_PATH"], "w", encoding="utf-8") as fh:
        fh.write("EXECUTED\n")
"#,
    );

    // Case A: server rejects with compatible=false, protocol_version=2.0.0
    let out_a = sandbox
        .command(wells_bin())
        .env("SENTINEL_PATH", &sentinel)
        .env("MOCK_ACK_COMPAT", "false")
        .env("MOCK_REMOTE_VER", "2.0.0")
        .args([
            "exec",
            "--json",
            "--transport-cmd",
            "python3",
            "--transport-cmd",
            mock_mismatch.to_str().unwrap(),
            "--",
            "/bin/echo",
            "never-runs",
        ])
        .output()
        .expect("run version mismatch exec (case A)");
    assert_eq!(
        out_a.status.code(),
        Some(i32::from(TRANSPORT_EXIT_CODE_VERSION_MISMATCH))
    );
    let json_a: Value = serde_json::from_slice(&out_a.stdout).expect("mismatch JSON A");
    assert_eq!(json_a["ok"], false);
    assert_eq!(json_a["error_kind"], "version_mismatch");
    assert_eq!(json_a["local_version"], TRANSPORT_PROTOCOL_VERSION);
    assert_eq!(json_a["remote_version"], "2.0.0");
    assert!(
        !sentinel.exists(),
        "ExecStart must never be sent after version mismatch"
    );

    // Case B: misbehaving remote sets compatible=true but advertises major 9.0.0 -> client still rejects!
    let out_b = sandbox
        .command(wells_bin())
        .env("SENTINEL_PATH", &sentinel)
        .env("MOCK_ACK_COMPAT", "true")
        .env("MOCK_REMOTE_VER", "9.0.0")
        .args([
            "exec",
            "--json",
            "--transport-cmd",
            "python3",
            "--transport-cmd",
            mock_mismatch.to_str().unwrap(),
            "--",
            "/bin/echo",
            "never-runs",
        ])
        .output()
        .expect("run version mismatch exec (case B)");
    assert_eq!(
        out_b.status.code(),
        Some(i32::from(TRANSPORT_EXIT_CODE_VERSION_MISMATCH))
    );
    let json_b: Value = serde_json::from_slice(&out_b.stdout).expect("mismatch JSON B");
    assert_eq!(json_b["error_kind"], "version_mismatch");
    assert_eq!(json_b["remote_version"], "9.0.0");
    assert!(!sentinel.exists());

    // Case C: remote shell outputs plain non-protocol banner text
    let mock_banner = write_executable(
        sandbox.root_dir(),
        "mock_banner.py",
        r#"#!/usr/bin/env python3
import sys
sys.stdout.write("Welcome to remote host\nbash: wells: command not found\n")
sys.stdout.flush()
"#,
    );
    let out_c = sandbox
        .command(wells_bin())
        .args([
            "exec",
            "--json",
            "--transport-cmd",
            "python3",
            "--transport-cmd",
            mock_banner.to_str().unwrap(),
            "--",
            "/bin/echo",
            "never-runs",
        ])
        .output()
        .expect("run non-protocol banner exec");
    assert_eq!(
        out_c.status.code(),
        Some(i32::from(TRANSPORT_EXIT_CODE_PROTOCOL_ERROR))
    );
    let json_c: Value = serde_json::from_slice(&out_c.stdout).expect("banner JSON C");
    assert_eq!(json_c["ok"], false);
    assert_eq!(json_c["error_kind"], "protocol_error");
    assert!(
        json_c["error"]
            .as_str()
            .unwrap_or("")
            .contains("Welcome to remote host")
    );
}

#[tokio::test]
async fn exec_and_server_handle_abrupt_disconnect_cleanly_with_zero_orphans() {
    let sandbox = TestSandbox::new().expect("create TestSandbox");

    // Part 1: Client-side abrupt disconnect (mock remote drops mid-stream without ExecExit).
    let mock_drop = write_executable(
        sandbox.root_dir(),
        "mock_abrupt_drop.py",
        r#"#!/usr/bin/env python3
import json, os, struct, sys

MAGIC = b"WLTR"

def read_frame():
    hdr = sys.stdin.buffer.read(9)
    if len(hdr) < 9:
        return None
    tag = hdr[4]
    length = struct.unpack(">I", hdr[5:9])[0]
    payload = sys.stdin.buffer.read(length)
    return tag, payload

def write_frame(tag, payload):
    sys.stdout.buffer.write(MAGIC + bytes([tag]) + struct.pack(">I", len(payload)) + payload)
    sys.stdout.buffer.flush()

hello = read_frame()
assert hello and hello[0] == 0x01
write_frame(0x02, json.dumps({
    "protocol_version": "1.0.0",
    "binary_version": "0.1.0",
    "compatible": True,
}).encode("utf-8"))

exec_req = read_frame()
assert exec_req and exec_req[0] == 0x03

# Emit partial stdout then abruptly die without ExecExit.
write_frame(0x06, b"partial-output-before-crash\n")
sys.stderr.write("simulated network reset\n")
sys.stderr.flush()
os._exit(255)
"#,
    );

    let start = Instant::now();
    let drop_out = sandbox
        .command(wells_bin())
        .args([
            "exec",
            "--json",
            "--transport-cmd",
            "python3",
            "--transport-cmd",
            mock_drop.to_str().unwrap(),
            "--",
            "/bin/echo",
            "ignored",
        ])
        .output()
        .expect("run abrupt disconnect exec");
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "abrupt disconnect should return promptly"
    );
    assert_eq!(
        drop_out.status.code(),
        Some(i32::from(TRANSPORT_EXIT_CODE_DISCONNECTED))
    );
    let drop_json: Value = serde_json::from_slice(&drop_out.stdout).expect("drop JSON");
    assert_eq!(drop_json["ok"], false);
    assert_eq!(drop_json["error_kind"], "disconnected");
    assert!(
        drop_json["error"]
            .as_str()
            .unwrap_or("")
            .contains("simulated network reset"),
        "expected transport stderr diagnostic in error: {drop_json}"
    );

    // Part 2: Server-side abrupt disconnect (`wells transport stdio` client drops pipes mid-exec
    // while remote stubborn child + grandchild are running -> zero remote orphans!).
    let pid_file = sandbox.root_dir().join("server_drop.pids");
    let stubborn_script = write_executable(
        sandbox.root_dir(),
        "server_drop_stubborn.py",
        r#"#!/usr/bin/env python3
import os, signal, subprocess, sys, time

signal.signal(signal.SIGTERM, signal.SIG_IGN)
grandchild = subprocess.Popen(
    ["python3", "-c", "import signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); time.sleep(60)"]
)
pid_file = sys.argv[1]
tmp = f"{pid_file}.{os.getpid()}.tmp"
with open(tmp, "w", encoding="utf-8") as fh:
    fh.write(f"{os.getpid()} {grandchild.pid}\n")
os.replace(tmp, pid_file)

while True:
    time.sleep(0.2)
"#,
    );

    let mut server_proc = Command::new(wells_bin())
        .args(["transport", "stdio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn wells transport stdio");
    let mut srv_in = server_proc.stdin.take().unwrap();
    let srv_out = server_proc.stdout.take().unwrap();

    // Send Hello + ExecStart over wire.
    let hello_wire = encode_frame(&Frame::Hello(TransportHello {
        protocol_version: TRANSPORT_PROTOCOL_VERSION.to_owned(),
        binary_version: "0.1.0".to_owned(),
    }))
    .unwrap();
    let exec_wire = encode_frame(&Frame::ExecStart(ExecRequest {
        argv: vec![
            "python3".to_owned(),
            stubborn_script.to_str().unwrap().to_owned(),
            pid_file.to_str().unwrap().to_owned(),
        ],
        cwd: None,
        env: Default::default(),
    }))
    .unwrap();
    srv_in.write_all(&hello_wire).expect("write Hello");
    srv_in.write_all(&exec_wire).expect("write ExecStart");
    srv_in.flush().expect("flush Hello+ExecStart");

    let (remote_pid, grandchild_pid) = wait_until(
        Duration::from_secs(5),
        Duration::from_millis(20),
        "remote stubborn process tree running",
        || {
            let pid_file = pid_file.clone();
            async move {
                let pair = read_pid_pair(&pid_file)?;
                if is_process_alive(pair.0) && is_process_alive(pair.1) {
                    Some(pair)
                } else {
                    None
                }
            }
        },
    )
    .await
    .expect("remote stubborn process tree should be running");

    // Abruptly close BOTH client pipe ends without sending Cancel.
    drop(srv_in);
    drop(srv_out);

    let srv_status = tokio::task::spawn_blocking(move || server_proc.wait().expect("wait server"))
        .await
        .expect("join server wait");
    assert!(
        srv_status.code().is_some(),
        "wells transport stdio should exit cleanly after abrupt peer disconnect"
    );

    // Verify ZERO orphan processes remain on the server side.
    wait_until(
        Duration::from_secs(3),
        Duration::from_millis(20),
        "server killed stubborn child process group on disconnect",
        || async move {
            if !is_process_alive(remote_pid) && !is_process_alive(grandchild_pid) {
                Some(())
            } else {
                None
            }
        },
    )
    .await
    .expect("server must kill entire stubborn child process group on abrupt disconnect");
}
