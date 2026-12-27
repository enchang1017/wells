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
  <a href="#keyboard-shortcuts">Shortcuts</a>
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
- Browse past sessions offline (even when the daemon is stopped) via `wells history`; opt in to merge Claude Code and Codex history with `wells history sources --enable claude` (read-only, index only).
- Resurrect a single agent with `wells resume <target>` or bring back an entire squad with `wells team revive <team>`, automatically invoking each vendor's native resume flag (`claude --resume`, `codex resume`, `agy --resume`, etc.).

### 3. Agent-Native `wells skill` &amp; Multi-Agent Hooks
Teach any local coding agent how to orchestrate a `wells` team in one command:
- `wells skill sync` copies the built-in `wells` skill plus your own skills into `~/.agents/skills/`, `~/.claude/skills/`, `~/.codex/skills/`, and `~/.gemini/antigravity/skills/`. Personal skills live in `~/.config/wells/skills/<name>/`; project skills in `<repo>/.wells/skills/<name>/` sync only after `wells skill show` + `wells skill trust --sha`, and only into the repo's `.claude/skills` and `.agents/skills` (added to `.git/info/exclude`).
- Every folder Wells writes carries `.wells-managed.json`; folders you wrote by hand are never changed or deleted, even with `--force`, and edited copies are skipped until you pass `--force` (which backs them up first). Preview with `wells skill sync --dry-run`, or use Settings › Skills in the app (optional auto-sync of personal skills while the app is open). `wells skill install` remains an alias for `sync --only wells`.
- `wells hooks install <agent>` installs safe, atomic, backup-protected hooks (supporting `claude`, `codex`, `gemini`, `opencode`, `cursor`, and `agy`) with `wells hooks ingest` forwarding stdin `session_id` / `thread_id` automatically.

### 4. Human-in-the-Loop `Needs You` &amp; Silent-Stuck Detection
Never hunt across 10 tabs for the one agent waiting on a permission prompt:
- **Prioritized Attention Queue**: `wells attention` (and the top `NEEDS YOU` bar in TUI &amp; GPUI) surfaces blocked agents sorted oldest-waiting first with team context, wait timer, reason, and suggested choices.
- **One-Step Quick Reply**: `wells reply <target> y` writes directly to the PTY and clears `Blocked` back to `Working`.
- **Conservative Stuck Detector**: If a `working` agent goes silent past `WELLS_STUCK_SECS` (default `90s`, `0` to disable) while displaying an interactive prompt (`[y/N]`, `Approve`, `Press Enter`, etc.), `wells` flags it as inferred `Needs You` and fires a native macOS notification.

### 5. Dual Control Surfaces: `wells ui` (TUI) &amp; `Wells.app` (GPUI)
- **`wells ui` (`ratatui`)**: Team Tree sidebar (`👑 LEAD` + worker hierarchy), per-agent glyphs &amp; brand colors, `NEEDS YOU` strip with inline Quick Reply, toggleable Agent Inspector Panel (`i`), and History/Revive modal (`H`).
- **`Wells.app` (GPUI 0.3 / Metal)**: Start a CLI in a project folder and organize sessions by team. The sidebar links to each team’s Dashboard and Workflow. Terminal tabs and nested splits remain attached to the workspace. Use `⌘P` to find a team or session.
- **AI Usage Panel**: the bottom of the team sidebar shows how much of each AI CLI's quota is left (Claude Code and Codex 5-hour / 7-day, Antigravity, Gemini CLI, Grok, Cursor) with reset countdowns. By default Wells only reads local CLI logs and the rate limits Claude Code reports to its status line in sessions Wells launches; asking each provider's unofficial usage API is a per-provider opt-in under Settings › Usage.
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

### Download for Apple Silicon

Wells runs on Apple Silicon Macs with macOS 14 or later. Each release ships the desktop app (which contains its own copy of the CLI) and a standalone CLI, so you don't need Rust.

1. Open the [latest release](https://github.com/enchang1017/wells/releases/latest) and download `Wells-<version>-macos-arm64.dmg`. To check the download, also get `SHA256SUMS` and run `shasum -a 256 -c SHA256SUMS --ignore-missing` in the download folder.
2. Open the DMG and drag **Wells** onto **Applications**.
3. Open it the first time. Releases are ad hoc signed and **not notarized** (Wells has no Apple Developer ID yet), so macOS blocks it the first time. Open **System Settings › Privacy & Security**, scroll down and click **Open Anyway** (on macOS 14 you can also right-click Wells in Applications and choose **Open**). Or remove the quarantine flag once:

```bash
xattr -dr com.apple.quarantine /Applications/Wells.app
```

**CLI only** — download `wells-<version>-macos-arm64.tar.gz` from the same release and put `wells` on your `PATH`:

```bash
tar -xzf wells-<version>-macos-arm64.tar.gz
sudo install -m 755 wells /usr/local/bin/wells
xattr -d com.apple.quarantine /usr/local/bin/wells 2>/dev/null || true
wells --version
```

**Updates and rollback** — Wells.app checks the latest GitHub release in the background (30 seconds after launch, then every 6 hours). It only shows a banner; nothing installs until you click **Install update** in the banner or in **Settings › Updates**. Before installing, Wells checks the SHA-256, the bundle id and version, and the app signature, then keeps the previous app so `wells update rollback` can restore it. Installing never stops the daemon or running sessions; quit and reopen Wells to use the new app. The same actions are available from the CLI: `wells update check`, `wells update apply` and `wells update status`. To turn background checks off, run `wells update policy --network off` or pick **Manual** in Settings; **Check now** still works. Pass `--cli-path /usr/local/bin/wells` to `wells update policy` to update a standalone CLI together with the app.

### Build from source

Use the current stable Rust toolchain. This build was tested with Rust 1.100.1. The checked-in lockfile pins the dependency versions used for release builds.

```bash
git clone https://github.com/enchang1017/wells.git
cd wells
./scripts/install-local.sh
```

`install-local.sh` pulls, installs the `wells` CLI with `cargo install`, bundles Wells.app, replaces `/Applications/Wells.app` (quitting a running copy first), restarts the daemon when it is a different build, and reopens the app. Run the same command to update. Restarting the daemon stops running sessions, so the script asks first; pass `--yes` to skip the question, `--no-pull` to build the current checkout as is, or `--no-open` to leave the app closed.

The following commands are optional. Run only the integrations you want to enable.

```bash
wells server launchd install
wells skill sync --only wells
wells hooks install claude
```

### Releasing

Before tagging a release, run `./scripts/check-legacy-skill-hashes.sh`. Wells upgrades an old single-file `wells/SKILL.md` that has no `.wells-managed.json` marker only when its hash is in `LEGACY_WELLS_SKILL_SHA256` (`crates/wells-core/src/skills/builtin.rs`); the script lists every released single-file skill and fails if one is missing. Since the split into `SKILL.md` plus `references/` (F70), new installs carry the marker, so the list only grows if a single-file version is ever released again.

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

### 4. Launch the TUI or native workspace
```bash
wells ui                    # Terminal dashboard (ratatui)
open /Applications/Wells.app # Installed app
# From a checkout after scripts/bundle-macos-app.sh
open target/release/Wells.app
```

Closing a pane or tab hides its session from the sidebar once its last open view closes. The process continues in the background. Use **⌘P** or **Agents** to reopen the session and restore its sidebar entry.

Use **⌘N** to launch a session. Projects can have several teams in the same directory. Choose the existing team to add a teammate, or create a new team with its own lead. To move a running standalone session into a team, select it, open **Inspector → Add to Team**, then choose a team in the same folder or create one. The running process, terminal and existing team leader are preserved. This requires a daemon with `session.adopt` support.

Open **Agents** to see the oldest requests for input first, followed by the other agents grouped by team. Use Tab to switch between All Agents and Needs You, arrow keys to select and Enter to focus. Provider-native activity opens its owning terminal. The foreground indicator in a managed shell reflects recognized executable identity. It does not assign the session to a team or infer agent progress from terminal text.

For Claude Code, inspect `wells hooks print claude` before opting in with `wells hooks install claude`. Install the updated preset again to add activity events to an older setup. The app can only show native collaborators reported by the provider. Their activity links back to the owning CLI. An independent Wells session has its own terminal. Installing the optional `wells` Skill is a separate step for agents that should orchestrate other CLIs.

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
| **History &amp; Hashes** | `wells history [--agent] [--team] [--cwd] [--limit]`, `wells history sources\|scan\|merged\|show\|forget`, `wells resume <target>`, `wells session bind-hash <target> <hash>`, `wells logs <target>`, `wells agents ls` |
| **Skills &amp; Hooks** | `wells skill ls \| show \| add \| remove \| enable \| disable \| trust \| untrust \| sync \| status \| print \| install`, `wells hooks print \| install \| test \| ingest` |
| **External Agents (Hermes, MCP)** | `wells discover [--json]`, `wells collab register \| ls \| dispatch \| send \| read \| task \| tasks \| events \| ack \| close \| bridge`, `wells result`, `wells skill sync --target hermes --hermes-profile <name>`, `wells mcp serve --as <id> [--allow-mutate] \| print-config` |
| **Daemon &amp; Remote** | `wells server start \| stop \| status \| launchd install \| uninstall`, `wells machine add \| ls \| rm`, `wells ui`, `wells schema` |
| **Desktop App** | `wells desktop windows`, `wells desktop state [--window ID]`, `wells desktop actions [--available]`, `wells desktop run <action-id> [-p K=V]`, `wells desktop screenshot <path.png> [--redact]`, `wells desktop diagnose` (all `--json`) |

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
| **`Wells.app` (GPUI)** | `⌘N` | Open session launcher |
| | `⌘,` | Open Settings to show or hide the team sidebar and Inspector, or use compact controls. Changes are saved with the workspace. |
| | `⌘P` | Go to waiting or recent work. Search by team, folder, tab or agent. Type Dashboard, Workflow or History to include those views. |
| | `⌘⇧P` / `⌘/` / `>` in Go to | Find actions and their shortcuts |
| | `⌘⇧A` / `⌘⇧U` | Toggle Agents / jump to the oldest Needs You request |
| | `⌘D` / `⌘⇧D` | Split right / split down |
| | `⌘T` / `⌘L` | New terminal tab / new Claude tab |
| | `⌘1`–`⌘9` / `⌘⇧[` `⌘⇧]` / `Ctrl+Tab` `Ctrl+Shift+Tab` | Select / cycle tabs |
| | `⌘[` / `⌘]` | Focus the previous / next managed agent session, across tabs |
| | `⌘W` / `⌘⇧W` | Close focused pane / close active tab; closing the last pane or tab closes the window |
| | `⌘⌥T` | Reopen the last closed tab or pane: splits and focus come back, running work is reattached, ended agents resume with their provider resume id |
| | `⌘H` / `⌘⌥H` / `⌘B` | Hide Wells / hide other apps / toggle sidebar |
| | `⌘I` / `⌘Y` | Toggle Agent Inspector Panel / History drawer (All: Wells + imported provider sessions, Sessions, Teams) |
| | `⌘⇧K` | Dev Tools (read-only): Kubernetes via your `kubectl` once enabled, listening ports and Docker, machine and per-session resources, Wells logs and saved trace links |
| | `⌘⌥←/→/↑/↓` | Navigate focused pane in the split tree |
| | `⌥←` / `⌥→` / `⌥⌫` / `⌘←` / `⌘→` / `⌘⌫` | Move by word / delete word / line start / line end / clear line in terminal |
| | `⌘R` / `⌘V` | Refresh sessions &amp; history / Paste to active input or terminal |

The Herdr profile also defines space cycling (`⌘⌥[` / `⌘⌥]`), pane swaps (`⌘⌥⇧` plus an arrow), split zoom (`⌘⇧Enter`), layout cycling (`⌘⇧L`), space selection (`Ctrl+1`–`Ctrl+9`), tab rename (`F2`), space rename (`⇧F2`), and zoom controls (`⌘+`, `⌘-`, `⌘0`). Wells.app does not currently expose those operations, so these chords remain unbound. Reopen closed tab (`⌘⌥T`) is available; see the table above.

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
- **Architecture Decision Records (`ADR-0001` – `ADR-0014`)**: [docs/adr/README.md](docs/adr/README.md)
- **Feature Board (`F00` – `F22`)**: [features/README.md](features/README.md)

## License

MIT — see [Cargo.toml](Cargo.toml).
