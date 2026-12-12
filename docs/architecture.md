# `wells` Architecture

`wells` is a macOS-first, agent-native persistent terminal runtime and workspace control plane written in Rust, inspired by `herdr-core` (`hc`) and `herdr-app`.

Its core principle is **strict decoupling**: real PTYs, VT screen buffers, and AI coding agent state live inside a lightweight background daemon (`wells-core`), while every CLI command, script, coding agent, TUI, or native macOS GUI connects over a typed JSON-RPC 2.0 Unix Domain Socket API.

---

## 1. High-Level System Architecture

```mermaid
flowchart TB
    subgraph Clients["Clients & Consumers"]
        CLI["wells CLI\n(run / ls / attach / read / send / wait / report)"]
        AgentCLI["Coding Agents as Clients\n(agents spawning sub-agents via CLI / RPC)"]
        FutureTUI["Phase 3: wells-tui\n(ratatui dashboard)"]
        FutureGUI["wells-app\n(macOS GPUI native app)"]
    end

    subgraph Transport["Local IPC Layer (macOS)"]
        Sock["Unix Domain Socket\n/tmp/wells-UID/daemon.sock\n(NDJSON + JSON-RPC 2.0)"]
    end

    subgraph Daemon["wells-core Background Daemon (tokio)"]
        RPC["JSON-RPC 2.0 Router\n& Connection Manager"]
        Registry["Session Registry\n(ID / Name / Metadata / State)"]
        EventBus["Broadcast Event Bus\n(lifecycle + status transitions)"]
        Notifier["macOS Notifier\n(blocked / error / done alerts)"]

        subgraph Session["Managed Terminal Session (1..N)"]
            PTY["macOS PTY\n(portable-pty + process group)"]
            OSC["OSC 7501 Stream Scanner\n(chunk-safe state parser)"]
            VT["Pure-Rust VT100 Engine\n(screen grid + scrollback + raw ring)"]
        end
    end

    subgraph Children["Hosted Processes"]
        Shell["zsh / bash / build tasks"]
        CodingAgent["Claude Code / Codex / Cursor Agent"]
        Hook["Detached Agent Hook\n(no TTY -> wells report)"]
    end

    CLI --> Sock
    AgentCLI --> Sock
    FutureTUI --> Sock
    FutureGUI --> Sock
    Hook -->|out-of-band RPC| Sock
    Hook -->|optional child events| Activity["Local session activity metadata"]
    Activity -->|read only| FutureGUI

    Sock --> RPC
    RPC --> Registry
    RPC --> EventBus
    Registry --> Session
    PTY <-->|master/slave fd| Shell
    PTY <-->|master/slave fd| CodingAgent
    PTY -->|stdout stream| OSC
    OSC -->|clean/raw bytes| VT
    OSC -->|status updates| Registry
    OSC -->|7501;? reply| PTY
    Registry --> EventBus
    EventBus --> Notifier
    EventBus -->|notifications| RPC
```

---

## 2. Cargo Workspace & Crate Dependency Graph

The workspace keeps protocol types, runtime logic, CLI presentation, and testing infrastructure cleanly separated so every layer can be tested in isolation and reused by future UI clients.

```mermaid
flowchart TD
    Protocol["crates/wells-protocol\n- JSON-RPC 2.0 codec & framing\n- Session / Event / Error DTOs\n- OSC 7501 status types\n- OpenRPC schema builder"]
    Core["crates/wells-core\n- Daemon lifecycle & Unix socket\n- PTY & process-group manager\n- VT100 screen + ring buffer\n- OSC 7501 streaming parser\n- Event bus & macOS notifier"]
    CLI["crates/wells-cli\n- `wells` binary (clap)\n- Auto-start client\n- Raw-mode attach + SIGWINCH"]
    Harness["crates/wells-test-harness\n- Isolated TempEnv & socket\n- Mock OSC 7501 / interactive agents\n- Real macOS PTY driver\n- JSON-RPC test client\n- Process / orphan leak detector"]
    FutureUI["Future: wells-tui / wells-app"]

    Core --> Protocol
    CLI --> Protocol
    CLI --> Core
    FutureUI --> Protocol
    Harness --> Protocol
    Harness --> Core
```

---

## 3. PTY, VT100, and OSC 7501 Data Pipeline

Every byte emitted by a child process flows through a deterministic, chunk-boundary-safe pipeline. Escape sequences split across arbitrary OS `read()` boundaries are buffered without corrupting UTF-8 or ANSI sequences.

```mermaid
flowchart LR
    Child["Child Process\n(Claude Code / zsh / script)"] -->|PTY slave write| MasterRead["PTY Reader Task\n(blocking read -> mpsc)"]
    MasterRead --> Ring["Raw Byte Ring Buffer\n(e.g. 256 KB)"]
    MasterRead --> Scanner["OSC 7501 Stream Scanner"]
    Scanner -->|Capability Probe\nESC ] 7501 ; ? ST| ProbeReply["Write ACK to PTY stdin"]
    Scanner -->|Status Frame\nstate=blocked:app=claude| StateUpdate["Update Session State\n& Emit Event"]
    Scanner -->|Output Bytes| VT["vt100::Parser\n(Screen Grid + 5000-line Scrollback)"]
    Scanner -->|Live Output Broadcast| AttachClients["Attached Clients\n(raw output stream)"]
```

---

## 4. Session & Agent State Machine

`wells` tracks two orthogonal states per session so a running process's lifecycle is never confused with the agent's semantic status:

1. **Process Lifecycle (`ProcessState`)**: `Starting` -> `Running` -> `Exited(exit_code | signal)`
2. **Agent Semantic Status (`AgentState`)**: Reported via OSC 7501 or `wells report`.

```mermaid
stateDiagram-v2
    [*] --> Idle: Session spawned
    Idle --> Working: OSC 7501 state=working
    Working --> Blocked: OSC 7501 state=blocked / needs_you\nor wells report
    Blocked --> Working: User sends input / agent resumes
    Working --> Done: OSC 7501 state=done
    Working --> Error: OSC 7501 state=error
    Blocked --> Done: Task completed
    Blocked --> Error: Task failed
    Done --> Working: New prompt sent
    Error --> Working: Retry / recovery
    Idle --> Exited: Process terminates
    Working --> Exited: Process terminates
    Blocked --> Exited: Process terminates
    Done --> Exited: Process terminates
    Error --> Exited: Process terminates
    Exited --> [*]
```

---

## 5. Key Sequence Flows

### 5.1 Agent-Spawning-Agent Orchestration (`run --bg` -> `wait` -> `read` -> `send`)

```mermaid
sequenceDiagram
    participant Parent as Parent Agent / User
    participant CLI as wells CLI
    participant Daemon as wells-core Daemon
    participant Sub as Helper Agent PTY

    Parent->>CLI: wells run --bg --name worker-1 -- claude ...
    CLI->>Daemon: RPC session.spawn
    Daemon->>Sub: openpty + spawn (inject WELLS_SESSION_ID, WELLS_SOCKET)
    Daemon-->>CLI: { id, name: "worker-1", pid }

    Parent->>CLI: wells wait worker-1 --state blocked,done,exited
    CLI->>Daemon: RPC session.wait

    Sub-->>Daemon: stdout: \e]7501;state=working:app=claude\e\\
    Daemon->>Daemon: state = Working (broadcast event)
    Sub-->>Daemon: stdout: \e]7501;state=blocked:app=claude:message=Approve?\e\\
    Daemon->>Daemon: state = Blocked (broadcast event + macOS notify)
    Daemon-->>CLI: wait resolved { state: "blocked", message: "Approve?" }

    Parent->>CLI: wells read worker-1 --lines 40
    CLI->>Daemon: RPC session.read
    Daemon-->>CLI: rendered VT100 text lines

    Parent->>CLI: wells send worker-1 "y"
    CLI->>Daemon: RPC session.send
    Daemon->>Sub: write "y\r" to PTY master
```

### 5.2 Interactive Attach & Detach (`Ctrl+\`)

```mermaid
sequenceDiagram
    participant User as Terminal (zsh/Ghostty/iTerm2)
    participant CLI as wells attach
    participant Daemon as wells-core Daemon
    participant PTY as Session PTY

    User->>CLI: wells attach worker-1
    CLI->>User: Enable raw mode + install SIGWINCH hook
    CLI->>Daemon: RPC session.attach (cols, rows)
    Daemon->>PTY: resize(cols, rows)
    Daemon-->>CLI: snapshot (vt100 contents_formatted)
    CLI-->>User: Render exact current screen & cursor

    loop Live Bidirectional Streaming
        PTY-->>Daemon: stdout bytes
        Daemon-->>CLI: notification session.output
        CLI-->>User: write raw bytes
        User->>CLI: keystrokes / SIGWINCH
        CLI->>Daemon: session.input / session.resize
        Daemon->>PTY: write stdin / resize PTY
    end

    User->>CLI: Press Ctrl+\ (0x1C)
    CLI->>Daemon: detach & close attach stream
    CLI->>User: Restore cooked terminal mode
    Note over Daemon,PTY: PTY keeps running uninterrupted in background
```

---

## 6. macOS-Specific Engineering Decisions

| Concern | macOS Strategy |
| :--- | :--- |
| **Unix Socket Path Limit** | macOS `sockaddr_un.sun_path` is strictly **104 bytes**. Default socket path is `/tmp/wells-<uid>/daemon.sock` (directory mode `0700`), overrideable via `WELLS_SOCKET`. |
| **Safe Daemonization** | Avoid `fork()` inside multi-threaded Tokio binaries on Darwin. Spawn `current_exe server run --daemonized` with `process_group(0)` / `setsid` and redirected stdio to `~/Library/Logs/wells/daemon.log`. |
| **Orphan Process Prevention** | Spawn each PTY child in its own process group. On `kill`, signal the full group (`killpg(-pgid, SIGTERM)` -> grace timeout -> `SIGKILL`). |
| **Native Notifications** | Trigger macOS Notification Center on transitions to `blocked` / `error` (and optional `done`), guarded by env flag (`WELLS_DISABLE_NOTIFICATIONS=1` in tests). |
| **LaunchAgent Support** | Phase 2 generates `~/Library/LaunchAgents/dev.wells.daemon.plist` for optional persistent background startup. |

---

## 7. Test Harness Architecture (`F00` Gatekeeper)

No feature (`F01+`) is marked done without passing the verification harness. The harness is built **first** so every feature lands with deterministic unit, integration, PTY, and leak tests from day one.

```mermaid
flowchart TB
    Runner["scripts/verify.sh\n(fmt + clippy + unit + integration + leak check)"]
    Runner --> Unit["Unit Tests\n- Protocol codec & schema\n- OSC 7501 chunk-boundary & fuzz-like edge cases\n- VT100 screen & scrollback snapshots"]
    Runner --> Integration["Integration Tests (wells-test-harness)"]

    subgraph Harness["wells-test-harness"]
        Sandbox["TestSandbox\n- Unique TempDir + short Unix socket\n- WELLS_DISABLE_NOTIFICATIONS=1\n- Automatic Drop cleanup"]
        MockAgents["Deterministic Mock Agents\n- OSC 7501 state emitter\n- Interactive stdin/echo responder\n- No-TTY hook caller (wells report)\n- Slow/hung SIGTERM-ignoring process"]
        PtyDriver["Real macOS PTY Driver\n- Drives `wells attach` in a real PTY\n- Sends keystrokes, SIGWINCH, Ctrl+\\"]
        RpcClient["Async JSON-RPC Test Client\n- Typed calls + event stream assertions\n- Strict per-op timeouts"]
        LeakCheck["Process & Resource Guard\n- Tracks spawned PIDs/PGIDs\n- Fails test if any daemon/child leaks on Drop"]
    end

    Integration --> Sandbox
    Sandbox --> MockAgents
    Sandbox --> PtyDriver
    Sandbox --> RpcClient
    Sandbox --> LeakCheck
```

### Verification Layers Required for Every Feature
1. **Unit tests**: Pure logic (parsers, state machines, codecs, error handling) with boundary/malformed input coverage.
2. **Protocol/Contract tests**: JSON-RPC request/response/error/notification compatibility and OpenRPC schema validation.
3. **Real-OS Integration tests**: Actual macOS Unix sockets, real PTYs, real child processes, signal delivery, and timeout enforcement.
4. **Hygiene & Leak checks**: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, zero orphaned child processes or leftover sockets after test teardown.

## Team workspace

[ADR-0014](adr/ADR-0014-team-workspace.md) describes how Wells.app maps live sessions and provider events to the team sidebar. A working directory is a launch default. The persisted team ID distinguishes two groups sharing that directory, and each managed session ID identifies a terminal target. The native workflow displays observed parent relationships. A provider may omit a parent, model or usage figure.

The optional Claude activity path carries metadata from the local hooks to the app. It is separate from terminal input and does not create a daemon session for a provider child. The CLI and the desktop client must resolve the same local state directory. The Skill teaches an agent to use the Wells CLI and is independent of this telemetry.
