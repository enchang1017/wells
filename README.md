<p align="center">
  <img src="assets/AppIcon.png" alt="wells icon" width="140" />
</p>

<h1 align="center">wells</h1>

<p align="center">
  <strong>macOS-first, agent-native persistent terminal runtime &amp; cross-agent team control plane in Rust</strong>
</p>

<p align="center">
  Run persistent background PTYs, orchestrate heterogeneous AI coding agent teams (<code>agy</code>, <code>claude</code>, <code>codex</code>, <code>grok</code>, <code>gemini</code>, <code>cursor</code>, <code>opencode</code>), persist native session hashes for instant revive, and supervise every agent from CLI, TUI, or a native Metal-accelerated GPUI macOS app.
</p>

---

## Highlights

- **Persistent Daemon &amp; Typed IPC (`wells-core` / `wells-protocol`)**: Background macOS daemon over Unix Domain Socket (NDJSON JSON-RPC 2.0 + OpenRPC 1.3.2 via `wells schema`), pure-Rust VT100 screen engine, process-group isolation with zero-orphan cleanup, `launchd` integration, and atomic session persistence.
- **Cross-Agent Teams (`wells team`)**: Let one **Team Lead** session (e.g., `agy`) spawn and coordinate workers across different coding agents (`claude`, `codex`, `grok`, `gemini`, `cursor`, `opencode`) with `team create / spawn / status / msg / broadcast / handoff / promote / up`, plus optional `--worktree` git isolation.
- **Native Session Hash Persistence &amp; Instant Revive (`wells history` / `wells resume` / `wells team revive`)**: Built-in adapter registry auto-captures each vendor agent's native conversation/session hash (via hooks, OSC 7501, stdout detection, or `wells session bind-hash`) so any exited session—or an entire team—can be resurrected with its original conversation context.
- **Agent-Native Skills &amp; Multi-Agent Hooks (`wells skill` / `wells hooks`)**: Ships an embedded cross-agent orchestration `SKILL.md` (`wells skill install --target all`) and hook presets for 6 coding agents with automatic stdin `session_id` ingestion (`wells hooks ingest`).
- **Human-in-the-Loop `Needs You` (`wells attention` / `wells reply`)**: Prioritized attention queue with suggested choices, one-step `Quick Reply`, conservative silent-prompt stuck detection (`WELLS_STUCK_SECS`), and native macOS notifications.
- **Terminal Dashboard &amp; Native macOS GPUI Desktop App (`wells-tui` / `wells-app`)**:
  - `wells ui`: Team Tree hierarchy (`👑 LEAD` + worker tree), per-agent badges &amp; brand colors, `NEEDS YOU` quick-reply strip, toggleable Agent Inspector Panel (`i`), and History/Revive modal (`H`).
  - `wells-app`: Metal-accelerated GPUI desktop client with Agent Icons, Team Tabs + `Single / Split / 2x2 Grid` layouts, top Needs You banner, dockable Agent Inspector Panel, and History &amp; Team Revive drawer.
- **Multi-Machine SSH Federation (`wells machine`)**: Aggregate and control remote `wells` daemons over transparent SSH Unix socket forwarding.

---

## Quick Start (macOS)

```bash
# 1. Enable repository git hooks (pre-commit + pre-push)
./scripts/install-hooks.sh

# 2. Build & verify the full workspace
./scripts/verify.sh

# 3. Install the embedded cross-agent SKILL.md for local coding agents
cargo run -p wells-cli -- skill install --target all

# 4. Inspect built-in agent adapters (icons, accent colors, native resume rules)
cargo run -p wells-cli -- agents ls
```

### Cross-Agent Team Workflow

```bash
# Create a team with a Lead session and spawn heterogeneous workers in isolated git worktrees
wells team create alpha --lead <lead-session>
wells team spawn alpha --agent claude --name architect --worktree --task "Design API"
wells team spawn alpha --agent codex  --name builder   --worktree --task "Implement"
wells team spawn alpha --agent grok   --name reviewer  --task "Review diff"

# Inspect hierarchy, hand off context across agents, and handle human approvals
wells team status alpha
wells team handoff alpha --from architect --to builder --note "Spec ready"
wells attention
wells reply builder y

# Browse offline history and revive a single session or the entire team using saved session hashes
wells history
wells resume builder
wells team revive alpha
```

### Launch TUI or Native macOS App

```bash
# Terminal UI Dashboard
cargo run -p wells-cli -- ui

# Bundle & open the native macOS GPUI app (Apple Silicon)
./scripts/bundle-macos-app.sh
open target/release/Wells.app
```

---

## Workspace Crates

| Crate | Purpose |
| :--- | :--- |
| `crates/wells-protocol` | JSON-RPC 2.0 codec, domain DTOs (`AgentKind`, `TeamRole`, `AttentionInfo`), OpenRPC 1.3.2 schema |
| `crates/wells-core` | Daemon runtime, PTY/process-group manager, VT100 engine, OSC 7501 parser, adapters, team/session persistence, stuck detector, macOS notifier &amp; `launchd`, SSH federation |
| `crates/wells-cli` | `wells` CLI (`run`, `ls`, `attach`, `read`, `send`, `wait`, `report`, `team`, `history`, `resume`, `attention`, `reply`, `skill`, `hooks`, `agents`, `machine`, `logs`, `ui`, `schema`) |
| `crates/wells-tui` | `ratatui` Team Tree Dashboard, Inspector Panel, Quick Reply &amp; History Revive |
| `crates/wells-app` | Native macOS GPUI (`0.3.0`) desktop client |
| `crates/wells-test-harness` | Isolated `TestSandbox`, mock OSC 7501 / interactive agents, PTY driver &amp; leak detector |

---

## Documents

- **Agent &amp; Engineering Operating Manual**: [AGENTS.md](AGENTS.md)
- **Architecture &amp; Diagrams**: [docs/architecture.md](docs/architecture.md)
- **Architecture Decision Records (ADRs)**: [docs/adr/README.md](docs/adr/README.md)
- **Feature Board (`F00`–`F20`)**: [features/README.md](features/README.md)
