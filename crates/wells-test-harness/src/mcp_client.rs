use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::sandbox::TestSandbox;

const POLL_INTERVAL: Duration = Duration::from_millis(10);

pub struct McpClient {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    next_id: u64,
    timeout: Duration,
}

impl McpClient {
    pub fn start(sandbox: &mut TestSandbox, bin: impl AsRef<Path>, args: &[&str]) -> Result<Self> {
        let mut command = sandbox.command(bin);
        command
            .args(args)
            .env(
                "WELLS_AGENTS_CONFIG",
                sandbox.root_dir().join("agents.json"),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .process_group(0);
        let mut child = command.spawn().context("failed to start the MCP server")?;
        sandbox.track_pgid(child.id());
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().context("MCP server stdout")?;
        let (sender, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            stdin,
            lines,
            next_id: 1,
            timeout: Duration::from_secs(10),
        })
    }

    pub fn initialize(&mut self) -> Result<Value> {
        let params = json!({
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": { "name": "wells-test", "version": "0" },
        });
        let reply = self.request("initialize", params)?;
        self.send_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)?;
        Ok(reply)
    }

    pub fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.send_request(method, params)?;
        let reply = self.receive()?;
        if reply["id"] != id {
            bail!("expected a reply to {method} (id {id}), got {reply}");
        }
        Ok(reply)
    }

    pub fn call_tool(&mut self, name: &str, arguments: Value) -> Result<Value> {
        self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )
    }

    pub fn send_request(&mut self, method: &str, params: Value) -> Result<u64> {
        let id = self.next_id;
        self.next_id += 1;
        let request = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        self.send_line(&request.to_string())?;
        Ok(id)
    }

    pub fn cancel(&mut self, id: u64) -> Result<()> {
        let params = json!({ "requestId": id });
        let note =
            json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": params });
        self.send_line(&note.to_string())
    }

    pub fn send_line(&mut self, line: &str) -> Result<()> {
        let stdin = self.stdin.as_mut().context("MCP server stdin is closed")?;
        stdin.write_all(format!("{line}\n").as_bytes())?;
        stdin.flush().context("failed to write to the MCP server")
    }

    pub fn receive(&mut self) -> Result<Value> {
        let line = self
            .lines
            .recv_timeout(self.timeout)
            .context("no message from the MCP server")?;
        let message: Value = serde_json::from_str(&line)
            .with_context(|| format!("MCP stdout line is not JSON: {line:?}"))?;
        if message["jsonrpc"] != "2.0" {
            bail!("MCP stdout line is not JSON-RPC 2.0: {line:?}");
        }
        Ok(message)
    }

    pub fn close(mut self, limit: Duration) -> Result<ExitStatus> {
        drop(self.stdin.take());
        let deadline = Instant::now() + limit;
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status);
            }
            if Instant::now() >= deadline {
                bail!("MCP server still running {limit:?} after stdin closed");
            }
            std::thread::sleep(POLL_INTERVAL);
        }
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
