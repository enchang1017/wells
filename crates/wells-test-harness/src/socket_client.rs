use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

/// Async NDJSON / JSON-RPC 2.0 client over Unix Domain Socket with strict timeouts for tests.
pub struct RawSocketClient {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
}

impl RawSocketClient {
    /// Connects to a Unix socket, retrying until `timeout` expires.
    pub async fn wait_and_connect(path: &Path, timeout: Duration) -> Result<Self> {
        let deadline = Instant::now() + timeout;
        loop {
            match UnixStream::connect(path).await {
                Ok(stream) => {
                    let (read_half, write_half) = stream.into_split();
                    return Ok(Self {
                        reader: BufReader::new(read_half),
                        writer: write_half,
                    });
                }
                Err(err) => {
                    if Instant::now() >= deadline {
                        bail!(
                            "timed out after {:?} connecting to socket {:?}: {}",
                            timeout,
                            path,
                            err
                        );
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
        }
    }

    /// Sends one NDJSON line.
    pub async fn send_json(&mut self, value: &Value) -> Result<()> {
        let mut line = serde_json::to_string(value).context("failed to serialize JSON frame")?;
        line.push('\n');
        self.writer
            .write_all(line.as_bytes())
            .await
            .context("failed to write to Unix socket")?;
        self.writer
            .flush()
            .await
            .context("failed to flush Unix socket")?;
        Ok(())
    }

    /// Reads one NDJSON line within `timeout`.
    pub async fn recv_json(&mut self, timeout: Duration) -> Result<Value> {
        let mut line = String::new();
        let read_res = tokio::time::timeout(timeout, self.reader.read_line(&mut line))
            .await
            .with_context(|| format!("timed out after {:?} reading JSON frame", timeout))?;

        let n = read_res.context("failed reading line from Unix socket")?;
        if n == 0 {
            bail!("Unix socket closed before receiving a JSON frame");
        }
        serde_json::from_str(&line)
            .with_context(|| format!("invalid JSON frame received: {:?}", line))
    }

    /// Sends a JSON-RPC 2.0 request and awaits the next response frame.
    pub async fn rpc_call(
        &mut self,
        id: u64,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value> {
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        self.send_json(&req).await?;
        self.recv_json(timeout).await
    }
}
