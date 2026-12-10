use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use portable_pty::{Child, CommandBuilder, ExitStatus, MasterPty, PtySize, native_pty_system};

/// Drives any command (including `wells attach` or interactive mock agents) inside a real macOS PTY.
pub struct PtyTestDriver {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    output: Arc<(Mutex<Vec<u8>>, Condvar)>,
    _reader_thread: JoinHandle<()>,
}

impl PtyTestDriver {
    /// Spawns `program` with `args` and `env` inside a real PTY of size `(cols, rows)`.
    pub fn spawn(
        program: impl AsRef<Path>,
        args: &[&str],
        env: &BTreeMap<String, String>,
        cols: u16,
        rows: u16,
    ) -> Result<Self> {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .context("failed to open macOS PTY")?;

        let mut cmd = CommandBuilder::new(program.as_ref());
        cmd.args(args);
        for (k, v) in env {
            cmd.env(k, v);
        }

        let child = pair
            .slave
            .spawn_command(cmd)
            .context("failed to spawn command in PTY")?;
        drop(pair.slave);

        let mut reader = pair
            .master
            .try_clone_reader()
            .context("failed to clone PTY master reader")?;
        let writer = pair
            .master
            .take_writer()
            .context("failed to take PTY master writer")?;

        let output = Arc::new((Mutex::new(Vec::<u8>::new()), Condvar::new()));
        let reader_output = Arc::clone(&output);
        let reader_thread = std::thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            loop {
                match reader.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        let (lock, cvar) = &*reader_output;
                        if let Ok(mut buf) = lock.lock() {
                            buf.extend_from_slice(&chunk[..n]);
                            cvar.notify_all();
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Self {
            master: pair.master,
            writer,
            child,
            output,
            _reader_thread: reader_thread,
        })
    }

    /// Writes raw bytes into the PTY input stream.
    pub fn write_bytes(&mut self, bytes: &[u8]) -> Result<()> {
        self.writer
            .write_all(bytes)
            .context("failed to write bytes to PTY")?;
        self.writer.flush().context("failed to flush PTY writer")?;
        Ok(())
    }

    /// Writes a line followed by carriage return (`\r`).
    pub fn write_line(&mut self, line: &str) -> Result<()> {
        let mut buf = line.as_bytes().to_vec();
        buf.push(b'\r');
        self.write_bytes(&buf)
    }

    /// Sends `Ctrl+\` (`0x1C`), the default `wells attach` detach sequence.
    pub fn send_ctrl_backslash(&mut self) -> Result<()> {
        self.write_bytes(&[0x1c])
    }

    /// Resizes the real PTY, delivering `SIGWINCH` to the foreground process group on macOS.
    pub fn resize(&mut self, cols: u16, rows: u16) -> Result<()> {
        self.master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .context("failed to resize PTY")
    }

    /// Returns a lossy UTF-8 snapshot of all output captured so far.
    pub fn output_snapshot(&self) -> String {
        let (lock, _) = &*self.output;
        let buf = lock.lock().expect("pty output mutex poisoned");
        String::from_utf8_lossy(&buf).into_owned()
    }

    /// Returns a copy of raw captured bytes so far.
    pub fn raw_output_snapshot(&self) -> Vec<u8> {
        let (lock, _) = &*self.output;
        lock.lock().expect("pty output mutex poisoned").clone()
    }

    /// Blocks until `needle` appears in the captured PTY output or `timeout` expires.
    pub fn wait_for_output(&self, needle: &str, timeout: Duration) -> Result<String> {
        let (lock, cvar) = &*self.output;
        let deadline = Instant::now() + timeout;
        let mut buf = lock.lock().expect("pty output mutex poisoned");

        loop {
            let text = String::from_utf8_lossy(&buf);
            if text.contains(needle) {
                return Ok(text.into_owned());
            }
            let now = Instant::now();
            if now >= deadline {
                bail!(
                    "timed out after {:?} waiting for PTY output {:?}; captured so far:\n{}",
                    timeout,
                    needle,
                    text
                );
            }
            let remaining = deadline - now;
            let (new_buf, _) = cvar
                .wait_timeout(buf, remaining)
                .expect("pty condvar wait failed");
            buf = new_buf;
        }
    }

    /// Waits for the child process to exit within `timeout`.
    pub fn wait_exit(&mut self, timeout: Duration) -> Result<ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self
                .child
                .try_wait()
                .context("failed to poll PTY child status")?
            {
                return Ok(status);
            }
            if Instant::now() >= deadline {
                bail!("timed out after {:?} waiting for PTY child exit", timeout);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for PtyTestDriver {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
