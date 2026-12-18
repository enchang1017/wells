//! Desktop control endpoint: a per-process Unix socket next to the daemon socket that lets
//! `wells desktop` inspect and drive running `wells-app` windows (F41, ADR-0031).

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::Value;
use wells_protocol::desktop::{
    DESKTOP_PROTOCOL_VERSION, DesktopCall, DesktopPingResult, DesktopWindowInfo,
    DesktopWindowsResult, desktop_error_code,
};
use wells_protocol::{JsonRpcError, JsonRpcRequest, JsonRpcResponse};

pub const DESKTOP_SOCKET_PREFIX: &str = "desktop-";
pub const DESKTOP_SOCKET_SUFFIX: &str = ".sock";
pub const DEFAULT_WINDOW_REPLY_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REQUEST_LINE_BYTES: u64 = 1024 * 1024;
const ACCEPT_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Reply produced by a window for one desktop call.
pub type DesktopReply = Result<Value, JsonRpcError>;

/// Returns `<daemon socket dir>/desktop-<pid>.sock`.
pub fn desktop_socket_path(daemon_socket: &Path, pid: u32) -> PathBuf {
    let name = format!("{DESKTOP_SOCKET_PREFIX}{pid}{DESKTOP_SOCKET_SUFFIX}");
    match daemon_socket.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(name),
        _ => PathBuf::from(name),
    }
}

/// Extracts the owning PID from a `desktop-<pid>.sock` file name.
pub fn parse_desktop_socket_pid(file_name: &str) -> Option<u32> {
    let digits = file_name
        .strip_prefix(DESKTOP_SOCKET_PREFIX)?
        .strip_suffix(DESKTOP_SOCKET_SUFFIX)?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|pid| *pid > 0)
}

/// A desktop control socket found next to the daemon socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopEndpoint {
    pub pid: u32,
    pub path: PathBuf,
    pub alive: bool,
}

/// Lists `desktop-<pid>.sock` files beside `daemon_socket`, marking whose PID is still alive.
pub fn scan_desktop_endpoints<F>(
    daemon_socket: &Path,
    is_alive: F,
) -> io::Result<Vec<DesktopEndpoint>>
where
    F: Fn(u32) -> bool,
{
    let dir = match daemon_socket.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    let mut endpoints = Vec::new();
    for entry in entries {
        let entry = entry?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(parse_desktop_socket_pid)
        else {
            continue;
        };
        endpoints.push(DesktopEndpoint {
            pid,
            path: entry.path(),
            alive: is_alive(pid),
        });
    }
    endpoints.sort_by_key(|endpoint| endpoint.pid);
    Ok(endpoints)
}

/// Removes desktop sockets whose owning process is gone (never touches live or own sockets).
pub fn remove_stale_desktop_sockets<F>(
    daemon_socket: &Path,
    own_pid: u32,
    is_alive: F,
) -> io::Result<Vec<PathBuf>>
where
    F: Fn(u32) -> bool,
{
    let mut removed = Vec::new();
    for endpoint in scan_desktop_endpoints(daemon_socket, is_alive)? {
        if endpoint.alive || endpoint.pid == own_pid {
            continue;
        }
        fs::remove_file(&endpoint.path)?;
        removed.push(endpoint.path);
    }
    Ok(removed)
}

/// One request forwarded from the socket thread to a window's UI thread.
pub struct DesktopRequest {
    pub call: DesktopCall,
    reply: Sender<DesktopReply>,
}

impl DesktopRequest {
    /// Builds a request plus the receiver its reply will arrive on.
    pub fn new(call: DesktopCall) -> (Self, Receiver<DesktopReply>) {
        let (reply, rx) = mpsc::channel();
        (Self { call, reply }, rx)
    }

    /// Sends the reply back; returns `false` when the requester already gave up.
    pub fn respond(self, reply: DesktopReply) -> bool {
        self.reply.send(reply).is_ok()
    }
}

struct WindowSlot {
    sender: Sender<DesktopRequest>,
    active: bool,
}

/// Registry of open windows that can answer desktop calls.
#[derive(Clone, Default)]
pub struct DesktopControlHub {
    windows: Arc<Mutex<BTreeMap<u64, WindowSlot>>>,
}

/// Keeps a window registered with the hub until dropped.
pub struct WindowRegistration {
    hub: DesktopControlHub,
    id: u64,
}

impl WindowRegistration {
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Records whether this window is the key (focused) window.
    pub fn set_active(&self, active: bool) {
        if let Some(slot) = self.hub.lock().get_mut(&self.id) {
            slot.active = active;
        }
    }
}

impl Drop for WindowRegistration {
    fn drop(&mut self) {
        self.hub.lock().remove(&self.id);
    }
}

impl DesktopControlHub {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<u64, WindowSlot>> {
        self.windows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Registers a window and returns the receiver its UI thread must drain.
    pub fn register(&self, id: u64) -> (WindowRegistration, Receiver<DesktopRequest>) {
        let (sender, receiver) = mpsc::channel();
        self.lock().insert(
            id,
            WindowSlot {
                sender,
                active: false,
            },
        );
        let registration = WindowRegistration {
            hub: self.clone(),
            id,
        };
        (registration, receiver)
    }

    pub fn window_ids(&self) -> Vec<u64> {
        self.lock().keys().copied().collect()
    }

    /// Picks the requested window, else the focused one, else the first open window.
    pub fn resolve_window(&self, requested: Option<u64>) -> Result<u64, JsonRpcError> {
        let windows = self.lock();
        if windows.is_empty() {
            return Err(no_window_error());
        }
        if let Some(id) = requested {
            return if windows.contains_key(&id) {
                Ok(id)
            } else {
                let open: Vec<String> = windows.keys().map(u64::to_string).collect();
                Err(JsonRpcError::new(
                    desktop_error_code::WINDOW_NOT_FOUND,
                    format!(
                        "window {id} is not open (open windows: {})",
                        open.join(", ")
                    ),
                ))
            };
        }
        let focused = windows
            .iter()
            .find(|(_, slot)| slot.active)
            .map(|(id, _)| *id);
        Ok(focused.unwrap_or_else(|| *windows.keys().next().expect("non-empty")))
    }

    /// Sends `call` to one window and waits for its reply.
    pub fn call_window(&self, id: u64, call: DesktopCall, timeout: Duration) -> DesktopReply {
        let sender = self
            .lock()
            .get(&id)
            .map(|slot| slot.sender.clone())
            .ok_or_else(no_window_error)?;
        let method = call.method();
        let (request, reply) = DesktopRequest::new(call);
        sender.send(request).map_err(|_| no_window_error())?;
        match reply.recv_timeout(timeout) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => Err(JsonRpcError::new(
                desktop_error_code::WINDOW_UNRESPONSIVE,
                format!(
                    "window {id} did not answer {method} within {}ms",
                    timeout.as_millis()
                ),
            )),
            Err(RecvTimeoutError::Disconnected) => Err(no_window_error()),
        }
    }

    /// Routes a parsed call to the right window(s) and builds the JSON result.
    pub fn dispatch(
        &self,
        info: &DesktopServerInfo,
        window: Option<u64>,
        call: DesktopCall,
        timeout: Duration,
    ) -> DesktopReply {
        match call {
            DesktopCall::Ping => to_value(&DesktopPingResult {
                pid: info.pid,
                app_version: info.app_version.clone(),
                protocol_version: DESKTOP_PROTOCOL_VERSION,
                window_count: self.window_ids().len(),
            }),
            DesktopCall::Windows => self.collect_windows(info, window, timeout),
            other => {
                let id = self.resolve_window(window)?;
                self.call_window(id, other, timeout)
            }
        }
    }

    fn collect_windows(
        &self,
        info: &DesktopServerInfo,
        window: Option<u64>,
        timeout: Duration,
    ) -> DesktopReply {
        let ids = match window {
            Some(_) => vec![self.resolve_window(window)?],
            None => self.window_ids(),
        };
        if ids.is_empty() {
            return Err(no_window_error());
        }
        let mut windows = Vec::with_capacity(ids.len());
        for id in ids {
            let value = self.call_window(id, DesktopCall::Windows, timeout)?;
            let mut parsed: DesktopWindowInfo = serde_json::from_value(value)
                .map_err(|err| JsonRpcError::internal_error(format!("window {id}: {err}")))?;
            parsed.pid = info.pid;
            windows.push(parsed);
        }
        to_value(&DesktopWindowsResult {
            pid: info.pid,
            app_version: info.app_version.clone(),
            windows,
        })
    }
}

fn no_window_error() -> JsonRpcError {
    JsonRpcError::new(
        desktop_error_code::NO_WINDOW,
        "Wells is running but no window is open",
    )
}

fn to_value<T: serde::Serialize>(value: &T) -> DesktopReply {
    serde_json::to_value(value).map_err(|err| JsonRpcError::internal_error(err.to_string()))
}

/// Identity reported by `desktop.ping` and stamped on window listings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopServerInfo {
    pub pid: u32,
    pub app_version: String,
}

/// Socket server answering desktop calls on a background thread.
pub struct DesktopControlServer {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl DesktopControlServer {
    /// Binds `path` (owner-only), replacing a leftover socket file, and starts accepting.
    pub fn start(
        path: PathBuf,
        hub: DesktopControlHub,
        info: DesktopServerInfo,
        reply_timeout: Duration,
    ) -> io::Result<Self> {
        crate::paths::validate_socket_path(&path)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err.to_string()))?;
        remove_leftover_socket(&path)?;
        let listener = UnixListener::bind(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let thread = thread::Builder::new()
            .name("wells-desktop-control".to_owned())
            .spawn(move || accept_loop(listener, hub, info, reply_timeout, thread_stop))?;
        Ok(Self {
            path,
            stop,
            thread: Some(thread),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for DesktopControlServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            eprintln!("wells: desktop control accept thread panicked");
        }
        if let Err(err) = fs::remove_file(&self.path)
            && err.kind() != io::ErrorKind::NotFound
        {
            eprintln!(
                "wells: failed to remove desktop control socket {}: {err}",
                self.path.display()
            );
        }
    }
}

fn remove_leftover_socket(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_socket() => fs::remove_file(path),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} exists and is not a socket", path.display()),
        )),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn accept_loop(
    listener: UnixListener,
    hub: DesktopControlHub,
    info: DesktopServerInfo,
    reply_timeout: Duration,
    stop: Arc<AtomicBool>,
) {
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _)) => {
                let hub = hub.clone();
                let info = info.clone();
                let spawned = thread::Builder::new()
                    .name("wells-desktop-conn".to_owned())
                    .spawn(move || {
                        if let Err(err) = serve_connection(stream, &hub, &info, reply_timeout) {
                            eprintln!("wells: desktop control connection failed: {err}");
                        }
                    });
                if let Err(err) = spawned {
                    eprintln!("wells: failed to spawn desktop control connection: {err}");
                }
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(ACCEPT_POLL_INTERVAL);
            }
            Err(err) => {
                eprintln!("wells: desktop control accept failed: {err}");
                thread::sleep(ACCEPT_POLL_INTERVAL);
            }
        }
    }
}

fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
    let mut uid: libc::uid_t = 0;
    let mut gid: libc::gid_t = 0;
    // SAFETY: `getpeereid` only writes the two out-parameters for a valid socket descriptor.
    let rc = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) };
    if rc == 0 {
        Ok(uid)
    } else {
        Err(io::Error::last_os_error())
    }
}

fn serve_connection(
    stream: UnixStream,
    hub: &DesktopControlHub,
    info: &DesktopServerInfo,
    reply_timeout: Duration,
) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    // SAFETY: `geteuid` has no preconditions.
    let own_uid = unsafe { libc::geteuid() };
    let peer = peer_uid(&stream)?;
    if peer != own_uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("rejected desktop control peer uid {peer}"),
        ));
    }
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    loop {
        let mut line = String::new();
        let read = (&mut reader)
            .take(MAX_REQUEST_LINE_BYTES)
            .read_line(&mut line)?;
        if read == 0 {
            return Ok(());
        }
        if !line.ends_with('\n') && read as u64 >= MAX_REQUEST_LINE_BYTES {
            let response = JsonRpcResponse::err(
                None,
                JsonRpcError::invalid_request("request line exceeds 1 MiB"),
            );
            write_response(&mut writer, &response)?;
            return Ok(());
        }
        if line.trim().is_empty() {
            continue;
        }
        let response = handle_line(line.trim(), hub, info, reply_timeout);
        write_response(&mut writer, &response)?;
    }
}

/// Parses one NDJSON request line and produces its response.
pub fn handle_line(
    line: &str,
    hub: &DesktopControlHub,
    info: &DesktopServerInfo,
    reply_timeout: Duration,
) -> JsonRpcResponse {
    let request: JsonRpcRequest = match serde_json::from_str(line) {
        Ok(request) => request,
        Err(err) => return JsonRpcResponse::err(None, JsonRpcError::parse_error(err.to_string())),
    };
    let id = request.id.clone();
    let reply = DesktopCall::parse(&request.method, request.params)
        .and_then(|(window, call)| hub.dispatch(info, window, call, reply_timeout));
    match reply {
        Ok(value) => JsonRpcResponse::ok(id, value),
        Err(error) => JsonRpcResponse::err(Some(id), error),
    }
}

fn write_response(writer: &mut UnixStream, response: &JsonRpcResponse) -> io::Result<()> {
    let mut encoded = serde_json::to_string(response).map_err(io::Error::other)?;
    encoded.push('\n');
    writer.write_all(encoded.as_bytes())?;
    writer.flush()
}

/// Failure of a desktop client call.
#[derive(Debug)]
pub enum DesktopClientError {
    Io(io::Error),
    Protocol(String),
    Remote(JsonRpcError),
}

impl std::fmt::Display for DesktopClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(err) => write!(f, "desktop control I/O error: {err}"),
            Self::Protocol(message) => write!(f, "desktop control protocol error: {message}"),
            Self::Remote(err) => write!(f, "{} (code {})", err.message, err.code),
        }
    }
}

impl std::error::Error for DesktopClientError {}

impl From<io::Error> for DesktopClientError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Blocking NDJSON client for one desktop control socket.
pub struct DesktopClient {
    writer: UnixStream,
    reader: BufReader<UnixStream>,
    next_id: u64,
}

impl DesktopClient {
    /// Connects to a desktop socket with a read/write timeout.
    pub fn connect(path: &Path, timeout: Duration) -> io::Result<Self> {
        let stream = UnixStream::connect(path)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        let writer = stream.try_clone()?;
        Ok(Self {
            writer,
            reader: BufReader::new(stream),
            next_id: 1,
        })
    }

    /// Sends one request and waits for its response.
    pub fn call(
        &mut self,
        method: &str,
        params: Option<Value>,
    ) -> Result<Value, DesktopClientError> {
        let id = self.next_id;
        self.next_id += 1;
        let request = JsonRpcRequest::new(id, method, params);
        let mut encoded = serde_json::to_string(&request)
            .map_err(|err| DesktopClientError::Protocol(err.to_string()))?;
        encoded.push('\n');
        self.writer.write_all(encoded.as_bytes())?;
        self.writer.flush()?;
        let mut line = String::new();
        if self.reader.read_line(&mut line)? == 0 {
            return Err(DesktopClientError::Protocol(
                "desktop control socket closed before replying".to_owned(),
            ));
        }
        let response: JsonRpcResponse = serde_json::from_str(line.trim())
            .map_err(|err| DesktopClientError::Protocol(err.to_string()))?;
        if let Some(error) = response.error {
            return Err(DesktopClientError::Remote(error));
        }
        response
            .result
            .ok_or_else(|| DesktopClientError::Protocol("response without result".to_owned()))
    }
}

#[cfg(test)]
#[path = "desktop_control_tests.rs"]
mod tests;
