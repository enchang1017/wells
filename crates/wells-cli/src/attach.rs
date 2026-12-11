use std::io::{self, ErrorKind, IsTerminal, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::process::ExitCode;

use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc;
use wells_core::{AttachEvent, DaemonClient, RuntimePaths, encode_named_key};
use wells_protocol::{
    DEFAULT_COLS, DEFAULT_ROWS, SessionAttachParams, SessionSnapshotNotification,
};

/// Default CLI detach key name (`Ctrl+\`, byte `0x1C`).
pub const DEFAULT_DETACH_KEY: &str = "ctrl-\\";

/// Parses a `--detach-key` specification into its single ASCII control byte.
///
/// Uses [`wells_core::encode_named_key`] and rejects multi-byte or non-control keys.
pub fn parse_detach_key(key: &str) -> Result<u8, String> {
    let encoded = encode_named_key(key).map_err(|err| format!("invalid --detach-key: {err}"))?;
    if encoded.len() != 1 || encoded[0] >= 0x20 {
        return Err(format!(
            "invalid --detach-key {key:?}: must be a single-byte control key (e.g., ctrl-\\, ctrl-], ctrl-a..ctrl-z)"
        ));
    }
    Ok(encoded[0])
}

/// Scans a raw stdin chunk (including multi-byte paste buffers) for `detach_byte`.
///
/// Returns `(bytes_before_detach, detached)`:
/// - If `detach_byte` is absent, returns `(chunk, false)`.
/// - If `detach_byte` is present at index `i`, returns `(&chunk[..i], true)`.
pub fn scan_for_detach(chunk: &[u8], detach_byte: u8) -> (&[u8], bool) {
    match chunk.iter().position(|&b| b == detach_byte) {
        Some(idx) => (&chunk[..idx], true),
        None => (chunk, false),
    }
}

/// Formats an initial [`SessionSnapshotNotification`] into terminal escape sequences that
/// clear the local screen, replay the VT100 formatted contents, and restore cursor state.
pub fn render_snapshot_bytes(snapshot: &SessionSnapshotNotification) -> Vec<u8> {
    let mut out = Vec::with_capacity(snapshot.data.len() + 32);
    out.extend_from_slice(b"\x1b[2J\x1b[H");
    out.extend_from_slice(&snapshot.data);
    let row = snapshot.cursor_row.saturating_add(1);
    let col = snapshot.cursor_col.saturating_add(1);
    out.extend_from_slice(format!("\x1b[{row};{col}H").as_bytes());
    if snapshot.cursor_hidden {
        out.extend_from_slice(b"\x1b[?25l");
    } else {
        out.extend_from_slice(b"\x1b[?25h");
    }
    out
}

/// RAII terminal raw-mode guard that guarantees cooked mode restoration on drop or panic.
pub struct RawModeGuard {
    active: bool,
    restore_fn: fn() -> io::Result<()>,
}

impl RawModeGuard {
    /// Enables raw mode when stdin is attached to a real TTY; no-op when non-interactive.
    pub fn enter_if_tty() -> io::Result<Self> {
        Self::enter_with(
            io::stdin().is_terminal(),
            crossterm::terminal::enable_raw_mode,
            crossterm::terminal::disable_raw_mode,
        )
    }

    fn enter_with(
        is_tty: bool,
        enable_fn: fn() -> io::Result<()>,
        restore_fn: fn() -> io::Result<()>,
    ) -> io::Result<Self> {
        if is_tty {
            enable_fn()?;
            Ok(Self {
                active: true,
                restore_fn,
            })
        } else {
            Ok(Self {
                active: false,
                restore_fn,
            })
        }
    }

    /// Returns `true` if raw mode was enabled and has not yet been restored.
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Idempotently restores cooked terminal mode if currently active.
    pub fn restore(&mut self) {
        if self.active {
            self.active = false;
            let _ = (self.restore_fn)();
        }
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

fn detect_terminal_size() -> (u16, u16) {
    match crossterm::terminal::size() {
        Ok((cols, rows)) if cols > 0 && rows > 0 => (cols, rows),
        _ => (DEFAULT_COLS, DEFAULT_ROWS),
    }
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

fn update_alt_screen_state(in_alt_screen: &mut bool, bytes: &[u8]) {
    if contains_subslice(bytes, b"\x1b[?1049h")
        || contains_subslice(bytes, b"\x1b[?1047h")
        || contains_subslice(bytes, b"\x1b[?47h")
    {
        *in_alt_screen = true;
    }
    if contains_subslice(bytes, b"\x1b[?1049l")
        || contains_subslice(bytes, b"\x1b[?1047l")
        || contains_subslice(bytes, b"\x1b[?47l")
    {
        *in_alt_screen = false;
    }
}

/// Escape sequence written to a TTY on detach to reset interactive TUI modes (mouse reporting,
/// bracketed paste, application cursor) without disturbing normal shell state.
const HOST_TTY_MODE_RESET: &[u8] =
    b"\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?2004l\x1b[?1l";

fn write_stdout_bytes(bytes: &[u8]) -> io::Result<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    let mut stdout = io::stdout().lock();
    stdout.write_all(bytes)?;
    stdout.flush()
}

struct StdinReaderGuard {
    cancel_write: Option<OwnedFd>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for StdinReaderGuard {
    fn drop(&mut self) {
        // Closing the write end immediately wakes `poll()` on the read end with POLLHUP.
        drop(self.cancel_write.take());
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn spawn_cancelable_stdin_reader(
    stdin_tx: mpsc::UnboundedSender<io::Result<Vec<u8>>>,
) -> io::Result<StdinReaderGuard> {
    let mut fds = [0 as libc::c_int; 2];
    let rc = unsafe { libc::pipe(fds.as_mut_ptr()) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    let cancel_read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let cancel_write = unsafe { OwnedFd::from_raw_fd(fds[1]) };

    let handle = std::thread::Builder::new()
        .name("wells-attach-stdin".to_owned())
        .spawn(move || {
            let mut stdin = io::stdin();
            let mut buf = [0u8; 4096];
            let cancel_fd = cancel_read.as_raw_fd();
            loop {
                let mut poll_fds = [
                    libc::pollfd {
                        fd: libc::STDIN_FILENO,
                        events: libc::POLLIN,
                        revents: 0,
                    },
                    libc::pollfd {
                        fd: cancel_fd,
                        events: libc::POLLIN,
                        revents: 0,
                    },
                ];
                let ready = unsafe { libc::poll(poll_fds.as_mut_ptr(), 2, -1) };
                if ready < 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() == ErrorKind::Interrupted {
                        continue;
                    }
                    let _ = stdin_tx.send(Err(err));
                    break;
                }
                if poll_fds[1].revents != 0 {
                    break;
                }
                if poll_fds[0].revents & libc::POLLNVAL != 0 {
                    break;
                }
                if poll_fds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                    match stdin.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            if stdin_tx.send(Ok(buf[..n].to_vec())).is_err() {
                                break;
                            }
                        }
                        Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                        Err(err) => {
                            let _ = stdin_tx.send(Err(err));
                            break;
                        }
                    }
                }
            }
            drop(cancel_read);
        })?;

    Ok(StdinReaderGuard {
        cancel_write: Some(cancel_write),
        handle: Some(handle),
    })
}

/// Runs the interactive `wells attach` session loop.
pub async fn handle_attach(paths: RuntimePaths, target: String, detach_byte: u8) -> ExitCode {
    // Register signal listeners before querying initial terminal size so an early SIGWINCH
    // during connection setup is never lost.
    let mut sigwinch = match signal(SignalKind::window_change()) {
        Ok(sig) => sig,
        Err(err) => {
            eprintln!("error: failed to install SIGWINCH handler: {err}");
            return ExitCode::FAILURE;
        }
    };
    let mut sigterm = match signal(SignalKind::terminate()) {
        Ok(sig) => sig,
        Err(err) => {
            eprintln!("error: failed to install SIGTERM handler: {err}");
            return ExitCode::FAILURE;
        }
    };
    let mut sighup = match signal(SignalKind::hangup()) {
        Ok(sig) => sig,
        Err(err) => {
            eprintln!("error: failed to install SIGHUP handler: {err}");
            return ExitCode::FAILURE;
        }
    };

    let (cols, rows) = detect_terminal_size();

    let client = match DaemonClient::connect(&paths.socket_path).await {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let attach_client = match client
        .session_attach(&SessionAttachParams { target, cols, rows })
        .await
    {
        Ok(client) => client,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let (_info, mut reader, mut writer) = attach_client.split();

    let mut raw_guard = match RawModeGuard::enter_if_tty() {
        Ok(guard) => guard,
        Err(err) => {
            eprintln!("error: failed to enable terminal raw mode: {err}");
            return ExitCode::FAILURE;
        }
    };

    // Use a dedicated OS thread (NOT `tokio::io::stdin()` / `spawn_blocking`) paired with a
    // cancelable self-pipe so exiting on detach or remote session exit never stalls
    // `tokio::Runtime::drop` and never steals subsequent keystrokes when returning to `wells ui`.
    let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<io::Result<Vec<u8>>>();
    let stdin_guard = match spawn_cancelable_stdin_reader(stdin_tx) {
        Ok(guard) => guard,
        Err(err) => {
            raw_guard.restore();
            eprintln!("error: failed to start stdin reader thread: {err}");
            return ExitCode::FAILURE;
        }
    };

    let is_tty = raw_guard.is_active();
    let mut stdin_open = true;
    let mut cursor_hidden = false;
    let mut in_alt_screen = false;
    let mut exit_code = ExitCode::SUCCESS;
    let mut error_msg: Option<String> = None;

    loop {
        tokio::select! {
            ev = reader.next_event() => {
                match ev {
                    Ok(AttachEvent::Snapshot(snapshot)) => {
                        cursor_hidden = snapshot.cursor_hidden;
                        update_alt_screen_state(&mut in_alt_screen, &snapshot.data);
                        let rendered = render_snapshot_bytes(&snapshot);
                        if let Err(err) = write_stdout_bytes(&rendered) {
                            if err.kind() != ErrorKind::BrokenPipe {
                                error_msg = Some(format!("failed writing terminal snapshot: {err}"));
                                exit_code = ExitCode::FAILURE;
                            }
                            break;
                        }
                    }
                    Ok(AttachEvent::Output(bytes)) => {
                        update_alt_screen_state(&mut in_alt_screen, &bytes);
                        if let Err(err) = write_stdout_bytes(&bytes) {
                            if err.kind() != ErrorKind::BrokenPipe {
                                error_msg = Some(format!("failed writing terminal output: {err}"));
                                exit_code = ExitCode::FAILURE;
                            }
                            break;
                        }
                    }
                    Ok(AttachEvent::Closed) => {
                        break;
                    }
                    Err(err) => {
                        error_msg = Some(err.to_string());
                        exit_code = ExitCode::FAILURE;
                        break;
                    }
                }
            }
            stdin_msg = async {
                if stdin_open {
                    stdin_rx.recv().await
                } else {
                    std::future::pending().await
                }
            } => {
                match stdin_msg {
                    Some(Ok(chunk)) => {
                        let (prefix, detached) = scan_for_detach(&chunk, detach_byte);
                        if !prefix.is_empty() && writer.send_input(prefix).await.is_err() {
                            break;
                        }
                        if detached {
                            let _ = writer.shutdown().await;
                            break;
                        }
                    }
                    Some(Err(err)) => {
                        error_msg = Some(format!("failed reading stdin: {err}"));
                        exit_code = ExitCode::FAILURE;
                        break;
                    }
                    None => {
                        if is_tty {
                            let _ = writer.shutdown().await;
                            break;
                        }
                        stdin_open = false;
                    }
                }
            }
            _ = sigwinch.recv() => {
                let (new_cols, new_rows) = detect_terminal_size();
                if writer.resize(new_cols, new_rows).await.is_err() {
                    break;
                }
            }
            _ = sigterm.recv() => {
                let _ = writer.shutdown().await;
                break;
            }
            _ = sighup.recv() => {
                let _ = writer.shutdown().await;
                break;
            }
        }
    }

    drop(stdin_guard);

    if is_tty {
        let _ = write_stdout_bytes(HOST_TTY_MODE_RESET);
        if in_alt_screen {
            let _ = write_stdout_bytes(b"\x1b[?1049l");
        }
        if cursor_hidden {
            let _ = write_stdout_bytes(b"\x1b[?25h");
        }
    }
    raw_guard.restore();

    if let Some(msg) = error_msg {
        eprintln!("error: {msg}");
    }
    exit_code
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use wells_protocol::SessionId;

    use super::*;

    #[test]
    fn parse_detach_key_accepts_control_keys_and_rejects_invalid() {
        assert_eq!(parse_detach_key(DEFAULT_DETACH_KEY).expect("default"), 0x1c);
        assert_eq!(parse_detach_key("ctrl-\\").expect("ctrl-backslash"), 0x1c);
        assert_eq!(
            parse_detach_key("ctrl-backslash").expect("ctrl-backslash alias"),
            0x1c
        );
        assert_eq!(parse_detach_key("ctrl-]").expect("ctrl-]"), 0x1d);
        assert_eq!(parse_detach_key("CTRL-]").expect("uppercase ctrl-]"), 0x1d);
        assert_eq!(parse_detach_key("ctrl-a").expect("ctrl-a"), 0x01);
        assert_eq!(parse_detach_key("ctrl-q").expect("ctrl-q"), 0x11);
        assert_eq!(parse_detach_key("esc").expect("esc"), 0x1b);

        // Multi-byte navigation keys, printable keys, and unknown keys must be rejected.
        assert!(parse_detach_key("up").is_err());
        assert!(parse_detach_key("space").is_err());
        assert!(parse_detach_key("backspace").is_err());
        assert!(parse_detach_key("bogus").is_err());
        assert!(parse_detach_key("").is_err());
    }

    #[test]
    fn scan_for_detach_handles_all_chunk_positions_and_custom_keys() {
        // Empty slice
        assert_eq!(scan_for_detach(b"", 0x1c), (&b""[..], false));

        // No match
        assert_eq!(
            scan_for_detach(b"hello world\r\n", 0x1c),
            (&b"hello world\r\n"[..], false)
        );

        // Single detach byte
        assert_eq!(scan_for_detach(&[0x1c], 0x1c), (&b""[..], true));

        // Detach byte at start of multi-byte paste buffer
        assert_eq!(scan_for_detach(b"\x1cafter", 0x1c), (&b""[..], true));

        // Detach byte in middle of multi-byte paste buffer
        assert_eq!(
            scan_for_detach(b"before\x1cafter", 0x1c),
            (&b"before"[..], true)
        );

        // Detach byte at end of multi-byte paste buffer
        assert_eq!(scan_for_detach(b"before\x1c", 0x1c), (&b"before"[..], true));

        // Multiple detach bytes stop at the first occurrence
        assert_eq!(scan_for_detach(b"ab\x1ccd\x1cef", 0x1c), (&b"ab"[..], true));

        // Custom detach key (`ctrl-]` = 0x1d): `0x1c` passes through untouched
        assert_eq!(scan_for_detach(b"x\x1cy", 0x1d), (&b"x\x1cy"[..], false));
        assert_eq!(scan_for_detach(b"x\x1dy", 0x1d), (&b"x"[..], true));
    }

    #[test]
    fn raw_mode_guard_restores_on_normal_drop_explicit_restore_and_panic() {
        static ENABLE_CALLS: AtomicUsize = AtomicUsize::new(0);
        static DISABLE_CALLS: AtomicUsize = AtomicUsize::new(0);

        fn mock_enable() -> io::Result<()> {
            ENABLE_CALLS.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn mock_disable() -> io::Result<()> {
            DISABLE_CALLS.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        ENABLE_CALLS.store(0, Ordering::SeqCst);
        DISABLE_CALLS.store(0, Ordering::SeqCst);

        // 1. Non-TTY does not enable or disable raw mode.
        {
            let guard =
                RawModeGuard::enter_with(false, mock_enable, mock_disable).expect("non-tty");
            assert!(!guard.is_active());
        }
        assert_eq!(ENABLE_CALLS.load(Ordering::SeqCst), 0);
        assert_eq!(DISABLE_CALLS.load(Ordering::SeqCst), 0);

        // 2. TTY enables raw mode and restores idempotently on explicit restore + drop.
        {
            let mut guard = RawModeGuard::enter_with(true, mock_enable, mock_disable).expect("tty");
            assert!(guard.is_active());
            guard.restore();
            assert!(!guard.is_active());
            guard.restore();
        }
        assert_eq!(ENABLE_CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(DISABLE_CALLS.load(Ordering::SeqCst), 1);

        // 3. Panic unwind still restores raw mode via Drop.
        let panicked = std::panic::catch_unwind(|| {
            let _guard =
                RawModeGuard::enter_with(true, mock_enable, mock_disable).expect("tty panic");
            panic!("simulated attach panic");
        });
        assert!(panicked.is_err());
        assert_eq!(ENABLE_CALLS.load(Ordering::SeqCst), 2);
        assert_eq!(DISABLE_CALLS.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn render_snapshot_bytes_clears_replays_and_positions_cursor() {
        let visible = SessionSnapshotNotification {
            session_id: SessionId::new("01sess"),
            cols: 80,
            rows: 24,
            cursor_row: 3,
            cursor_col: 7,
            cursor_hidden: false,
            data: b"READY\r\n".to_vec(),
        };
        let rendered = render_snapshot_bytes(&visible);
        let text = String::from_utf8_lossy(&rendered);
        assert!(text.starts_with("\x1b[2J\x1b[H"));
        assert!(text.contains("READY"));
        assert!(text.contains("\x1b[4;8H"));
        assert!(text.ends_with("\x1b[?25h"));

        let hidden = SessionSnapshotNotification {
            cursor_hidden: true,
            ..visible
        };
        let rendered_hidden = render_snapshot_bytes(&hidden);
        assert!(rendered_hidden.ends_with(b"\x1b[?25l"));
    }
}
