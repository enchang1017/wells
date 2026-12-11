<p align="center">
  <img src="assets/AppIcon.png" alt="wells" width="120" />
</p>

<h1 align="center">wells</h1>

<p align="center">
  <strong>The macOS-first, agent-native terminal runtime &amp; cross-agent team control plane.</strong>
</p>

<p align="center">
  Orchestrate heterogeneous AI coding agents (<code>agy</code>, <code>claude</code>, <code>codex</code>, <code>grok</code>, <code>gemini</code>, <code>cursor</code>, <code>opencode</code>) as one persistent team — with native session-hash revival, zero-polling waits, human-in-the-loop <em>Needs You</em> queues, and both a <code>ratatui</code> TUI and a Metal-accelerated GPUI macOS app.
</p>

<p align="center">
  <a href="https://github.com/enchang1017/wells/actions/workflows/ci.yml">
    <img src="https://github.com/enchang1017/wells/actions/workflows/ci.yml/badge.svg" alt="CI (macOS)" />
  </a>
  <img src="https://img.shields.io/badge/platform-macOS%20%28Apple%20Silicon%29-1c1c1f?logo=apple&logoColor=efece4" alt="macOS Apple Silicon" />
  <img src="https://img.shields.io/badge/rust-2024%20edition-1c1c1f?logo=rust&logoColor=d97757" alt="Rust 2024" />
  <img src="https://img.shields.io/badge/GUI-GPUI%20%2F%20Metal-1c1c1f" alt="GPUI Metal" />
  <img src="https://img.shields.io/badge/protocol-JSON--RPC%202.0%20%2F%20OpenRPC-1c1c1f" alt="JSON-RPC 2.0 / OpenRPC" />
  <img src="https://img.shields.io/badge/license-MIT-1c1c1f" alt="MIT License" />
</p>

<p align="center">
  <a href="#why-wells">Why wells?</a> &nbsp;·&nbsp;
  <a href="#supported-agents">Supported Agents</a> &nbsp;·&nbsp;
  <a href="#installation">Installation</a> &nbsp;·&nbsp;
  <a href="#quick-start">Quick Start</a> &nbsp;·&nbsp;
  <a href="#cli-reference">CLI Reference</a> &nbsp;·&nbsp;
  <a href="#keyboard-shortcuts">Shortcuts</a> &nbsp;·&nbsp;
  <a href="#architecture">Architecture</a>
</p>

<br />

<p align="center">
  <img src="assets/hero-preview.jpg" alt="Wells macOS GPUI workspace showing Team Tree, Needs You banner, 2x2 terminal grid, and Agent Inspector panel" width="100%" />
</p>

<p align="center">
  <sub><b>Wells</b> running a cross-agent team (<code>agy</code> as Lead + <code>claude</code>, <code>codex</code>, <code>grok</code> workers) — with <b>Needs You</b> inline approval, 2×2 terminal grid, and live <b>Session Hash</b> inspector.</sub>
</p>

---

## Why `wells`?

Running one AI coding agent in a terminal tab works fine. Running **five agents across different vendors** in parallel quickly breaks down: closing a window kills processes, agents overwrite each other's files, nobody knows who is waiting for approval, and rebooting wipes out every conversation context.

`wells` separates **execution** from **presentation**: real PTYs, VT100 screens, OSC 7501 status streams, and durable team/session metadata live inside a lightweight Rust background daemon (`wells-core`), while CLI scripts, lead agents, `wells ui` (TUI), and `Wells.app` (GPUI) attach cleanly over a typed Unix Domain Socket API.

| Capability | Raw Terminal Tabs | `tmux` / `screen` | **`wells`** |
| :--- | :---: | :---: | :---: |
| Survives closing terminal / GUI window | — | ✓ | ✓ (daemon + `launchd`) |
| Typed JSON-RPC 2.0 + OpenRPC API (`--json`) | — | — | ✓ |
| Cross-vendor **Agent Teams** (`Lead` → `Workers`) | — | — | ✓ |
| **Native Session Hash** capture &amp; instant team revive | — | — | ✓ |
| **Needs You** priority queue, Quick Reply &amp; stuck detection | — | — | ✓ |
| Zero-polling blocking waits (`wells wait`) &amp; event stream | — | — | ✓ |
| Built-in cross-agent `SKILL.md` &amp; multi-agent hooks installer | — | — | ✓ |
| Per-worker `--worktree` git isolation | — | — | ✓ |
| Native Metal-accelerated macOS desktop app (zero Electron) | — | — | ✓ (GPUI) |

---

## Key Features

### 1. Cross-Agent Teams &amp; Hierarchy (`wells team`)
Designate any session as **Team Lead** (e.g., `agy`) and let it spawn, monitor, message, and coordinate heterogeneous workers (`claude`, `codex`, `grok`, `gemini`, `cursor`, `opencode`) under one roof:
- **Structured Org Tree**: Every session tracks `team_id`, `role` (`lead` / `worker` / `solo`), `parent_session_id`, `agent_kind`, and `task_summary`.
- **Cross-Agent Handoff**: `wells team handoff` captures the source agent's recent VT100 output plus `git status --short` and delivers a structured briefing straight into the next agent's PTY.
- **Git Worktree Isolation**: Pass `--worktree` on `wells team spawn` to isolate each worker on its own `.worktrees/wells-<team>-<name>` branch so parallel agents never clobber each other.
- **Reusable Team Recipes**: Define squads in `~/.config/wells/teams/<recipe>.json` and spin up an entire team with `wells team up <recipe>`.

### 2. Native Session Hash Persistence &amp; Fast Revive
`wells` remembers both its own session audit trail **and each vendor agent's native conversation/thread ID** (`agent_session_hash`)—automatically captured via `wells hooks ingest`, OSC 7501 (`session_hash=`), stdout pattern detection, or `wells session bind-hash`:
- Browse past sessions offline (even when the daemon is stopped) via `wells history`.
- Resurrect a single agent with `wells resume <target>` or bring back an entire squad with `wells team revive <team>`, automatically invoking each vendor's native resume flag (`claude --resume`, `codex resume`, `agy --resume`, etc.).

### 3. Agent-Native `wells skill` &amp; Multi-Agent Hooks
Teach any local coding agent how to orchestrate a `wells` team in one command:
- `wells skill install --target all` installs the embedded cross-agent orchestration `SKILL.md` into `~/.agents/skills/`, `~/.claude/skills/`, `~/.codex/skills/`, and `~/.gemini/antigravity/skills/`.
- `wells hooks install <agent>` installs safe, atomic, backup-protected hooks (supporting `claude`, `codex`, `gemini`, `opencode`, `cursor`, and `agy`) with `wells hooks ingest` forwarding stdin `session_id` / `thread_id` automatically.

### 4. Human-in-the-Loop `Needs You` &amp; Silent-Stuck Detection
Never hunt across 10 tabs for the one agent waiting on a permission prompt:
- **Prioritized Attention Queue**: `wells attention` (and the top `NEEDS YOU` bar in TUI &amp; GPUI) surfaces blocked agents sorted oldest-waiting first with team context, wait timer, reason, and suggested choices.
- **One-Step Quick Reply**: `wells reply <target> y` writes directly to the PTY and clears `Blocked` back to `Working`.
- **Conservative Stuck Detector**: If a `working` agent goes silent past `WELLS_STUCK_SECS` (default `90s`, `0` to disable) while displaying an interactive prompt (`[y/N]`, `Approve`, `Press Enter`, etc.), `wells` flags it as inferred `Needs You` and fires a native macOS notification.

### 5. Dual Control Surfaces: `wells ui` (TUI) &amp; `Wells.app` (GPUI)
- **`wells ui` (`ratatui`)**: Team Tree sidebar (`👑 LEAD` + worker hierarchy), per-agent glyphs &amp; brand colors, `NEEDS YOU` strip with inline Quick Reply, toggleable Agent Inspector Panel (`i`), and History/Revive modal (`H`).
- **`Wells.app` (GPUI 0.3 / Metal)**: Native macOS desktop client with zero WebView/Electron overhead, Agent Icons, Team Tabs + `Single / Split / 2×2 Grid` layouts persisted in `~/.config/wells/layout.json`, dockable Agent Inspector with one-click `Copy Resume Cmd`, and a searchable History &amp; Team Revive drawer.
- **Multi-Machine SSH Federation**: `wells machine add user@host` aggregates remote `wells` daemons over transparent SSH Unix socket forwarding.

---

## Supported Agents

Built-in adapters ship in `wells-core::adapters` (inspect anytime with `wells agents ls`) and can be extended or overridden in `~/.config/wells/agents.json`:

| Agent | Kind | Glyph | Binary | Hooks Preset | Native Resume Command |
| :--- | :--- | :---: | :--- | :---: | :--- |
| **Antigravity** | `agy` | `◈` | `agy` | Settings JSON | `agy --resume {hash}` |
| **Claude Code** | `claude` | `✦` | `claude` | Settings JSON | `claude --resume {hash}` |
| **Codex** | `codex` | `⌘` | `codex` | Notify wrapper | `codex resume {hash}` |
| **Grok** | `grok` | `𝕏` | `grok` | OSC 7501 / CLI | `grok --resume {hash}` |
| **Gemini CLI** | `gemini` | `✧` | `gemini` | Settings JSON | `gemini --resume {hash}` |
| **Cursor Agent** | `cursor` | `▸` | `cursor-agent` | Wrapper script | `cursor-agent --resume {hash}` |
| **OpenCode** | `opencode` | `⬡` | `opencode` | Wrapper script | `opencode --session {hash}` |
| **Shell / Custom** | `shell` / `custom` | `$` | `$SHELL` | OSC 7501 / `wells report` | Replays original command in `cwd` |

<details>
<summary><b>Customizing adapters (<code>~/.config/wells/agents.json</code>) &amp; Team Recipes (<code>~/.config/wells/teams/*.json</code>)</b></summary>

#### Custom Agent Adapter Override (`~/.config/wells/agents.json`)
```json
{
  "agents": {
    "grok": {
      "display_name": "Grok CLI",
      "cli_binary": "grok",
      "icon_glyph": "𝕏",
      "accent_hex": "#E5E7EB",
      "resume_args": ["--resume", "{hash}"]
    }
  }
}
```

#### Team Recipe (`~/.config/wells/teams/feature-squad.json`)
```json
{
  "name": "feature-squad",
  "members": [
    { "agent": "agy",    "name": "lead",      "role": "lead",   "task": "Coordinate implementation" },
    { "agent": "claude", "name": "architect", "role": "worker", "task": "Review architecture & edge cases", "worktree": true },
    { "agent": "codex",  "name": "builder",   "role": "worker", "task": "Implement feature & unit tests",   "worktree": true },
    { "agent": "grok",   "name": "reviewer",  "role": "worker", "task": "Audit diff & security checks" }
  ]
}
```
Spin up the entire recipe in one command:
```bash
wells team up feature-squad
```
</details>

---

## Installation

**Requirements**: macOS (Apple Silicon recommended), Rust stable toolchain (`1.85+`, Rust 2024 edition).

```bash
git clone https://github.com/enchang1017/wells.git
cd wells

# 1. Install the `wells` CLI binary into ~/.cargo/bin
cargo install --path crates/wells-cli

# 2. (Optional) Build & install the native macOS GPUI app
./scripts/bundle-macos-app.sh
cp -R target/release/Wells.app /Applications/

# 3. (Optional) Register the background daemon with macOS launchd
wells server launchd install

# 4. Install the agent-native SKILL.md and coding-agent hooks
wells skill install --target all
wells hooks install claude
```

---

## Quick Start

### 1. Lead a Cross-Agent Team from One Main Session
```bash
# Register your lead session and spawn heterogeneous workers in isolated worktrees
wells team create alpha --lead agy-main
wells team spawn alpha --agent claude --name architect --worktree --task "Design API schema"
wells team spawn alpha --agent codex  --name builder   --worktree --task "Implement endpoints"
wells team spawn alpha --agent grok   --name reviewer  --task "Audit error handling"

# Inspect the live Team Tree (Lead + Workers, status, worktrees, session hashes)
wells team status alpha
```

### 2. Zero-Polling Agent Orchestration &amp; Cross-Agent Handoff
```bash
# Block until architect finishes or needs approval (no busy-wait loops)
wells wait architect --state blocked,done,error,exited --timeout 180 --json

# Hand off architect's recent output + git status directly to codex
wells team handoff alpha --from architect --to builder --note "API spec finalized, implement now"

# Broadcast an update to the whole team
wells team broadcast alpha "Rebase on main before opening PR"
```

### 3. Supervise Humans-in-the-Loop &amp; Revive Anytime
```bash
# List all agents waiting for human action (sorted oldest-waiting first)
wells attention

# Reply and automatically clear Blocked -> Working
wells reply builder y

# After a restart or the next day: inspect offline history & revive the whole squad
wells history --team alpha
wells team revive alpha
```

### 4. Launch TUI or Desktop Dashboard
```bash
wells ui                    # Terminal dashboard (ratatui)
open /Applications/Wells.app # Native macOS GPUI app
```

---

## CLI Reference

<details open>
<summary><b>Core Session, Team, Needs You, History &amp; Skill Commands</b></summary>

| Category | Commands |
| :--- | :--- |
| **Sessions** | `wells run [--bg] [--name] [--agent] [--team] [--role] [--task] [-- <cmd>]`, `wells ls [--running] [--json]`, `wells attach <target>`, `wells read <target> [-n N \| --raw]`, `wells send <target> [text] [--keys ...]`, `wells kill <target>`, `wells rm <target>` |
| **Events &amp; Waits** | `wells wait <target> --state blocked,done,error,exited [--timeout S]`, `wells events [--target <id>] [--json]`, `wells report --state <state> [--session-hash <id>] [--choice <opt>]` |
| **Cross-Agent Teams** | `wells team create`, `wells team ls`, `wells team status`, `wells team spawn [--worktree]`, `wells team msg`, `wells team broadcast`, `wells team handoff`, `wells team promote`, `wells team revive`, `wells team up <recipe>` |
| **Needs You** | `wells attention [--team <team>] [--json]`, `wells reply <target> <text> [--no-enter]` |
| **History &amp; Hashes** | `wells history [--agent] [--team] [--cwd] [--limit]`, `wells resume <target>`, `wells session bind-hash <target> <hash>`, `wells logs <target>`, `wells agents ls` |
| **Skills &amp; Hooks** | `wells skill print \| install \| status`, `wells hooks print \| install \| test \| ingest` |
| **Daemon &amp; Remote** | `wells server start \| stop \| status \| launchd install \| uninstall`, `wells machine add \| ls \| rm`, `wells ui`, `wells schema` |

</details>

---

## Keyboard Shortcuts

| Surface | Key | Action |
| :--- | :--- | :--- |
| **`wells ui` (TUI)** | `j` / `k` / `↑` / `↓` · `1`–`9` · `Tab` | Navigate Team Tree / direct jump / cycle |
| | `Enter` / `a` | Attach interactively (`Ctrl+\` to detach) |
| | `r` / `s` | Quick Reply to oldest `Needs You` (`1`–`9` choices) / Send text |
| | `i` | Toggle Agent Inspector Panel (hash, resume cmd, git, timeline) |
| | `H` | Open History &amp; Revive modal (`Tab`: Sessions/Teams, `Enter`: Revive) |
| | `n` / `K` / `d` / `R` / `?` / `q` | New session / Kill / Remove / Refresh / Help / Quit |
| **`Wells.app` (GPUI)** | `⌘N` | Spawn new session |
| | `⌘D` / `⌘G` | Toggle 2-Pane Split / Switch to 2×2 Grid |
| | `⌘I` / `⌘H` | Toggle Agent Inspector Panel / History &amp; Team Revive Drawer |
| | `⌘R` / `⌘V` | Refresh sessions &amp; history / Paste to active input or terminal |

---

## Architecture

```mermaid
flowchart TB
    subgraph Clients["Clients & Control Surfaces"]
        CLI["wells CLI\n(team / wait / attention / resume)"]
        Lead["Lead Coding Agent\n(agy / claude / codex via SKILL.md)"]
        TUI["wells-tui\n(ratatui Team Dashboard)"]
        GUI["wells-app\n(macOS GPUI / Metal)"]
    end

    subgraph IPC["Local & Remote IPC"]
        Sock["Unix Domain Socket\nNDJSON JSON-RPC 2.0 + OpenRPC 1.3.2"]
        SSH["wells machine\nSSH Socket Forwarding"]
    end

    subgraph Daemon["wells-core Background Daemon"]
        Router["RPC Router &amp; Event Bus"]
        PTY["macOS PTY &amp; Process Groups\n(portable-pty + zero-orphan killpg)"]
        Pipe["OSC 7501 + Session Hash Extractor\n+ Pure-Rust VT100 Engine"]
        Stuck["Stuck Detector &amp; macOS Notifier"]
        Store["Atomic State Store\n(sessions/*.json + teams/*.json)"]
    end

    CLI --> Sock
    Lead --> Sock
    TUI --> Sock
    GUI --> Sock
    SSH --> Sock
    Sock --> Router
    Router --> PTY
    PTY --> Pipe
    Pipe --> Router
    Router --> Stuck
    Router --> Store
```

### Workspace Layout

| Crate | Responsibility |
| :--- | :--- |
| [`crates/wells-protocol`](crates/wells-protocol) | JSON-RPC 2.0 framing, `AgentKind` / `TeamRole` / `AttentionInfo` DTOs, OpenRPC 1.3.2 schema |
| [`crates/wells-core`](crates/wells-core) | Daemon lifecycle, PTY &amp; process-group manager, VT100 engine, OSC 7501 parser, Adapter Registry, Team &amp; Session persistence, Stuck Detector, macOS notifications, `launchd`, SSH federation |
| [`crates/wells-cli`](crates/wells-cli) | `wells` binary, embedded `SKILL.md`, multi-agent hooks installer, raw-mode attach |
| [`crates/wells-tui`](crates/wells-tui) | `ratatui` Team Tree dashboard, Inspector Panel, Quick Reply, and History Revive |
| [`crates/wells-app`](crates/wells-app) | Native macOS GPUI (`0.3.0`) desktop client |
| [`crates/wells-test-harness`](crates/wells-test-harness) | Isolated `TestSandbox`, mock OSC 7501 &amp; interactive agents, real PTY driver, leak detector |

---

## Development &amp; Documentation

```bash
# Install version-controlled pre-commit & pre-push git hooks
./scripts/install-hooks.sh

# Run the full 6-gate verification suite (shellcheck, fmt, clippy -D warnings, unit, integration, leak check)
./scripts/verify.sh
```

- **Engineering &amp; Agent Operating Manual**: [AGENTS.md](AGENTS.md)
- **System Architecture &amp; Sequence Flows**: [docs/architecture.md](docs/architecture.md)
- **Architecture Decision Records (`ADR-0001` – `ADR-0012`)**: [docs/adr/README.md](docs/adr/README.md)
- **Feature Board (`F00` – `F20`)**: [features/README.md](features/README.md)

## License

MIT — see [Cargo.toml](Cargo.toml).
