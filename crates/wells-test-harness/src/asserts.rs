use std::future::Future;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};

/// macOS `sockaddr_un.sun_path` maximum length in bytes (including NUL terminator).
pub const MACOS_SUN_PATH_LIMIT: usize = 104;

/// Ensures a Unix domain socket path fits safely inside macOS's 104-byte `sun_path` limit.
pub fn assert_valid_macos_socket_path(path: &Path) -> Result<()> {
    let raw = path.as_os_str().as_encoded_bytes();
    if raw.len() >= MACOS_SUN_PATH_LIMIT {
        bail!(
            "Unix socket path {:?} is {} bytes (plus NUL), exceeding macOS limit of {} bytes",
            path,
            raw.len(),
            MACOS_SUN_PATH_LIMIT
        );
    }
    Ok(())
}

/// Polls an async condition until it returns `Some(T)` or `timeout` elapses.
pub async fn wait_until<F, Fut, T>(
    timeout: Duration,
    interval: Duration,
    description: &str,
    mut check: F,
) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<T>>,
{
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = check().await {
            return Ok(value);
        }
        if Instant::now() >= deadline {
            bail!("timed out after {:?} waiting for: {}", timeout, description);
        }
        tokio::time::sleep(interval).await;
    }
}

/// Polls a blocking condition until it holds or `timeout` elapses.
pub fn wait_until_blocking(
    timeout: Duration,
    description: &str,
    mut check: impl FnMut() -> bool,
) -> Result<()> {
    let deadline = Instant::now() + timeout;
    while !check() {
        if Instant::now() >= deadline {
            bail!("timed out after {:?} waiting for: {}", timeout, description);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

/// Blocks until `path` exists with non-empty contents and returns them, or fails after `timeout`.
pub fn wait_for_file(path: &Path, timeout: Duration) -> Result<String> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && !text.is_empty()
        {
            return Ok(text);
        }
        if Instant::now() >= deadline {
            bail!("timed out after {:?} waiting for {:?}", timeout, path);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
