use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// Terminator variant for OSC 7501 sequences.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OscTerminator {
    /// String Terminator: `ESC \` (`\x1b\\`)
    St,
    /// Bell: `BEL` (`\x07`)
    Bel,
}

/// One scripted step emitted by a mock OSC 7501 agent.
#[derive(Debug, Clone)]
pub struct OscStep {
    pub state: String,
    pub app: Option<String>,
    pub message: Option<String>,
    pub terminator: OscTerminator,
    pub delay_ms: u64,
    /// If `true`, emit the escape sequence 1 byte at a time to stress streaming parsers.
    pub byte_by_byte: bool,
}

impl OscStep {
    pub fn new(state: impl Into<String>) -> Self {
        Self {
            state: state.into(),
            app: None,
            message: None,
            terminator: OscTerminator::St,
            delay_ms: 0,
            byte_by_byte: false,
        }
    }

    pub fn app(mut self, app: impl Into<String>) -> Self {
        self.app = Some(app.into());
        self
    }

    pub fn message(mut self, message: impl Into<String>) -> Self {
        self.message = Some(message.into());
        self
    }

    pub fn terminator(mut self, terminator: OscTerminator) -> Self {
        self.terminator = terminator;
        self
    }

    pub fn delay_ms(mut self, delay_ms: u64) -> Self {
        self.delay_ms = delay_ms;
        self
    }

    pub fn byte_by_byte(mut self, split: bool) -> Self {
        self.byte_by_byte = split;
        self
    }

    /// Formats this step into the exact OSC 7501 escape sequence bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut payload = format!("state={}", self.state);
        if let Some(app) = &self.app {
            payload.push_str(&format!(":app={app}"));
        }
        if let Some(msg) = &self.message {
            payload.push_str(&format!(":message={msg}"));
        }
        let mut bytes = Vec::with_capacity(payload.len() + 12);
        bytes.extend_from_slice(b"\x1b]7501;");
        bytes.extend_from_slice(payload.as_bytes());
        match self.terminator {
            OscTerminator::St => bytes.extend_from_slice(b"\x1b\\"),
            OscTerminator::Bel => bytes.push(0x07),
        }
        bytes
    }
}

/// Generates deterministic executable mock agent scripts inside a sandbox directory.
pub struct MockAgentFactory<'a> {
    bin_dir: &'a Path,
}

impl<'a> MockAgentFactory<'a> {
    pub fn new(bin_dir: &'a Path) -> Self {
        Self { bin_dir }
    }

    fn write_executable(&self, name: &str, script: &str) -> Result<PathBuf> {
        let path = self.bin_dir.join(name);
        fs::write(&path, script)
            .with_context(|| format!("failed to write mock agent {:?}", path))?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
            .with_context(|| format!("failed to chmod +x {:?}", path))?;
        Ok(path)
    }

    /// Writes a deterministic Python-based agent that emits scripted OSC 7501 sequences.
    pub fn write_osc_emitter(&self, name: &str, steps: &[OscStep]) -> Result<PathBuf> {
        let mut body = String::from(
            "#!/usr/bin/env python3\nimport sys, time\n\ndef emit(raw: bytes, split: bool):\n    if split:\n        for b in raw:\n            sys.stdout.buffer.write(bytes([b]))\n            sys.stdout.buffer.flush()\n            time.sleep(0.002)\n    else:\n        sys.stdout.buffer.write(raw)\n        sys.stdout.buffer.flush()\n\n",
        );

        for (idx, step) in steps.iter().enumerate() {
            if step.delay_ms > 0 {
                body.push_str(&format!(
                    "time.sleep({:.3})\n",
                    step.delay_ms as f64 / 1000.0
                ));
            }
            let encoded = step.encode();
            let py_bytes: String = encoded.iter().map(|b| format!("\\x{b:02x}")).collect();
            body.push_str(&format!(
                "emit(b\"{py_bytes}\", {})\n",
                if step.byte_by_byte { "True" } else { "False" }
            ));
            body.push_str(&format!(
                "sys.stdout.write(\"STEP_{idx}:{}\\n\")\nsys.stdout.flush()\n",
                step.state
            ));
        }

        self.write_executable(name, &body)
    }

    /// Writes an interactive agent that emits OSC 7501 states and echoes stdin lines.
    ///
    /// Protocol:
    /// - Prints `READY` and emits `state=blocked:app=mock-interactive`.
    /// - For each input line:
    ///   - `quit` -> emits `state=done`, prints `BYE`, exits 0.
    ///   - `size` -> prints current terminal dimensions via `stty size` (`SIZE:<rows>x<cols>`).
    ///   - anything else -> emits `state=working`, prints `ECHO:<line>`, then `state=blocked`.
    pub fn write_interactive_echo(&self, name: &str) -> Result<PathBuf> {
        let script = r#"#!/bin/sh
printf '\033]7501;state=blocked:app=mock-interactive:message=waiting\033\\'
printf 'READY\n'
while IFS= read -r line; do
  if [ "$line" = "quit" ]; then
    printf '\033]7501;state=done:app=mock-interactive\033\\'
    printf 'BYE\n'
    exit 0
  elif [ "$line" = "size" ]; then
    dims=$(stty size 2>/dev/null || echo "0 0")
    printf 'SIZE:%s\n' "$dims"
  else
    printf '\033]7501;state=working:app=mock-interactive\033\\'
    printf 'ECHO:%s\n' "$line"
    printf '\033]7501;state=blocked:app=mock-interactive\033\\'
  fi
done
"#;
        self.write_executable(name, script)
    }

    /// Writes an agent that probes host OSC 7501 support (`ESC ] 7501 ; ? ST`) and checks reply.
    pub fn write_probe_agent(&self, name: &str) -> Result<PathBuf> {
        let script = r#"#!/usr/bin/env python3
import select, sys, termios, tty

fd = sys.stdin.fileno()
old = termios.tcgetattr(fd)
try:
    tty.setraw(fd)
    sys.stdout.buffer.write(b"\x1b]7501;?\x1b\\")
    sys.stdout.buffer.flush()
    buf = b""
    r, _, _ = select.select([fd], [], [], 2.0)
    if r:
        buf = sys.stdin.buffer.read1(256) if hasattr(sys.stdin.buffer, "read1") else sys.stdin.buffer.read(16)
finally:
    termios.tcsetattr(fd, termios.TCSADRAIN, old)

if b"7501" in buf:
    print("PROBE_ACK_OK", flush=True)
else:
    print(f"PROBE_ACK_TIMEOUT:{buf!r}", flush=True)
"#;
        self.write_executable(name, script)
    }

    pub fn write_paste_detecting_agent(&self, name: &str) -> Result<PathBuf> {
        let script = r#"#!/usr/bin/env python3
import os, sys, tty

fd = sys.stdin.fileno()
tty.setraw(fd)
bracketed = "--bracketed" in sys.argv

def w(s):
    os.write(1, s.encode())

if bracketed:
    w("\x1b[?2004h")
w("READY\r\n> ")
buf = ""
while True:
    data = os.read(fd, 65536)
    if not data:
        break
    text = data.decode("utf-8", "replace")
    if text == "\r":
        if buf:
            w("\r\nSUBMITTED:" + buf + "\r\n> ")
            buf = ""
        continue
    text = text.replace("\x1b[200~", "").replace("\x1b[201~", "")
    if "\r" in text:
        w("[paste]")
    text = text.replace("\r", " ")
    buf += text
    w(text)
"#;
        self.write_executable(name, script)
    }

    /// Writes a stubborn process tree that ignores `SIGTERM` and spawns a background child `sleep`,
    /// writing the child PID to `child_pid_file` so tests can verify process-group `SIGKILL` cleanup.
    pub fn write_stubborn_tree(&self, name: &str, child_pid_file: &Path) -> Result<PathBuf> {
        let pid_path = child_pid_file.to_string_lossy();
        let script = format!(
            r#"#!/bin/sh
trap '' TERM
sleep 60 &
child_pid=$!
printf '%s\n' "$child_pid" > "{pid_path}"
printf 'STUBBORN_READY\n'
while true; do
  sleep 1
done
"#
        );
        self.write_executable(name, &script)
    }

    /// Writes a detached hook script that closes TTY descriptors and runs `wells report`.
    pub fn write_no_tty_hook(&self, name: &str, wells_bin: &Path) -> Result<PathBuf> {
        let bin = wells_bin.to_string_lossy();
        let script = format!(
            r#"#!/bin/sh
exec </dev/null >/dev/null 2>&1
"{bin}" report --state blocked --app claude --message "hook-reported"
"#
        );
        self.write_executable(name, &script)
    }

    pub fn write_collab_replier(&self, name: &str, wells_bin: &Path) -> Result<PathBuf> {
        let script = COLLAB_REPLIER.replace("@WELLS_BIN@", &wells_bin.to_string_lossy());
        self.write_executable(name, &script)
    }
}

const COLLAB_REPLIER: &str = r#"#!/usr/bin/env python3
import html, re, shlex, subprocess, sys

WELLS = "@WELLS_BIN@"


def show(text):
    sys.stdout.write(text + "\n")
    sys.stdout.flush()


def wells(args, detached=False):
    done = subprocess.run(
        [WELLS, *args],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        start_new_session=detached,
        timeout=20,
        check=False,
    )
    output = " ".join(done.stdout.decode("utf-8", "replace").split())
    show(f"EXIT:{done.returncode}:{args[0]}:{output}")


def handle(line):
    found = re.search(r'<wells from="([^"]*)" msg="([^"]*)"[^>]*>(.*)</wells>', line)
    if not found:
        show("RAW:" + line)
        return
    sender, msg_id, body = found.group(1), found.group(2), html.unescape(found.group(3))
    show(f"GOT:{msg_id}:{body}")
    verb, _, rest = body.partition(" ")
    if verb in ("reply", "reply-detached"):
        wells(["send", sender, "--re", msg_id, rest], verb == "reply-detached")
    elif verb in ("run", "run-detached"):
        wells(shlex.split(rest), verb == "run-detached")


show("READY")
for argument in sys.argv[1:]:
    handle(argument)
for line in sys.stdin:
    handle(line.rstrip("\n"))
"#;
