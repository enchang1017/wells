use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::{Value, json};

use crate::asserts::assert_valid_macos_socket_path;

const CONNECTION_READ_TIMEOUT: Duration = Duration::from_secs(5);

/// Scripted NDJSON JSON-RPC 2.0 daemon stand-in bound to a real Unix socket.
///
/// Answers each request whose method has a canned result and returns `-32601` otherwise.
/// Lets integration tests drive the real `wells` CLI against a daemon that advertises
/// arbitrary versions or responses without building a second binary.
pub struct MockDaemon {
    socket_path: PathBuf,
    stop: Arc<AtomicBool>,
    requests: Arc<Mutex<Vec<String>>>,
    accept_thread: Option<JoinHandle<()>>,
}

impl MockDaemon {
    /// Binds `socket_path` and starts serving `results` (method name -> JSON-RPC `result`).
    pub fn start(socket_path: &Path, results: BTreeMap<String, Value>) -> Result<Self> {
        assert_valid_macos_socket_path(socket_path)?;
        let listener = UnixListener::bind(socket_path)
            .with_context(|| format!("failed to bind mock daemon socket {socket_path:?}"))?;
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let results = Arc::new(results);

        let thread_stop = Arc::clone(&stop);
        let thread_requests = Arc::clone(&requests);
        let accept_thread = std::thread::Builder::new()
            .name("wells-mock-daemon".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    if thread_stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(stream) = stream else { continue };
                    let results = Arc::clone(&results);
                    let requests = Arc::clone(&thread_requests);
                    let _ = std::thread::Builder::new()
                        .name("wells-mock-conn".into())
                        .spawn(move || serve_connection(stream, &results, &requests));
                }
            })
            .context("failed to spawn mock daemon accept thread")?;

        Ok(Self {
            socket_path: socket_path.to_path_buf(),
            stop,
            requests,
            accept_thread: Some(accept_thread),
        })
    }

    /// Builds a `server.status` result advertising the given protocol / binary versions.
    pub fn status_result(protocol_version: &str, binary_version: &str, socket: &Path) -> Value {
        json!({
            "protocol_version": protocol_version,
            "server_version": binary_version,
            "binary_version": binary_version,
            "pid": std::process::id(),
            "uptime_ms": 1,
            "session_count": 0,
            "running_session_count": 0,
            "socket_path": socket.to_string_lossy(),
        })
    }

    /// Method names received so far, in arrival order.
    pub fn requested_methods(&self) -> Vec<String> {
        self.requests
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }
}

impl Drop for MockDaemon {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = UnixStream::connect(&self.socket_path);
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
        let _ = fs::remove_file(&self.socket_path);
    }
}

fn serve_connection(
    stream: UnixStream,
    results: &BTreeMap<String, Value>,
    requests: &Mutex<Vec<String>>,
) {
    let _ = stream.set_read_timeout(Some(CONNECTION_READ_TIMEOUT));
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    for line in BufReader::new(stream).lines() {
        let Ok(line) = line else { break };
        let Ok(request) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let method = request["method"].as_str().unwrap_or_default().to_owned();
        if let Ok(mut guard) = requests.lock() {
            guard.push(method.clone());
        }
        let Some(id) = request.get("id").cloned() else {
            continue;
        };
        let response = match results.get(&method) {
            Some(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            None => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("method not found: {method}") },
            }),
        };
        let mut encoded = response.to_string();
        encoded.push('\n');
        if writer.write_all(encoded.as_bytes()).is_err() {
            break;
        }
    }
}
