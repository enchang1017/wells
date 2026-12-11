---
name: wells
description: >-
  Orchestrate persistent macOS PTY sessions and cross-agent coding teams
  (Claude Code, Codex, Grok, Antigravity, Gemini, Cursor, OpenCode) via the
  `wells` CLI. Use when acting as a Team Lead or Worker to spawn isolated
  worktree agents, wait without polling, read screens, hand off context,
  escalate to humans (`needs_you`), preserve session hashes, and revive
  historical sessions or full teams.
---

# `wells` — Cross-Agent Terminal Runtime & Team Orchestration Skill

`wells` runs persistent macOS PTY sessions inside a background daemon so coding
agents can collaborate across vendors, survive disconnects, block on real-time
state changes without polling, escalate to humans cleanly, and revive previous
conversations by native session hash.

Always pass `--json` when parsing command output programmatically.

---

## 1. Acting as a Cross-Agent Team Lead

Use `wells team` to coordinate workers from any coding agent (`claude`, `codex`,
`grok`, `agy`, `gemini`, `cursor`, `opencode`, `shell`):

```bash
# 1. Create a team (auto-binds $WELLS_SESSION_ID as Team Lead when run inside wells)
wells team create <team-name> --cwd /path/to/repo --notes "Ship feature X" --json
# Or bind a specific existing session as lead:
wells team create <team-name> --lead <session-target> --cwd /path/to/repo --json

# 2. Spawn workers in isolated git worktrees so agents never clobber each other's files
wells team spawn <team-name> \
  --agent claude \
  --name backend-dev \
  --role worker \
  --worktree \
  --task "Implement API endpoint and unit tests" \
  --json

wells team spawn <team-name> \
  --agent codex \
  --name frontend-dev \
  --worktree \
  --task "Build UI component" \
  --json

# Override the default adapter binary/args after `--` when needed:
wells team spawn <team-name> --agent gemini --name reviewer --worktree -- gemini -p "Review PR"

# 3. Inspect team hierarchy, live states, session hashes, and worktree paths
wells team status <team-name> --json
wells team ls --json

# 4. Communicate across agents (writes to target PTY + appends to team mailbox)
wells team msg <team-name> backend-dev "Schema finalized; add pagination support."
wells team broadcast <team-name> "Freeze edits; preparing final verification."

# 5. Hand off context (recent VT100 screen + git status + note) between agents
wells team handoff <team-name> \
  --from backend-dev \
  --to frontend-dev \
  --lines 40 \
  --note "API types are ready in src/types.ts; wire up client."

# 6. Change leadership, revive an entire offline team, or launch from a recipe
wells team promote <team-name> frontend-dev
wells team revive <team-name> --json
wells team up <recipe-name> --cwd /path/to/repo --json
```

---

## 2. Non-Polling Blocking Waits, Screen Reading & Input

**Never poll `wells ls` or `wells read` in a `sleep` loop.** Use event-driven
blocking waits instead:

```bash
# Block until a worker needs attention, finishes, errors, or exits (exit 124 on timeout)
wells wait <target> --state blocked,done,error,exited --timeout 120 --json

# Inspect the rendered VT100 terminal screen (or raw bytes with --raw)
wells read <target> -n 80
wells read <target> -n 80 --json

# Send text (appends Enter by default; use --no-enter to omit) or special keys
wells send <target> "Proceed with option 2 and run cargo test."
wells send <target> --keys ctrl-c
wells reply <target> "y"

# Stream real-time lifecycle and status events across sessions
wells events --json
```

For standalone background processes outside a team:

```bash
wells run --bg --name build-watch --cwd /path/to/repo -- cargo test
```

---

## 3. Human Escalation (`Needs You`)

When an agent requires a human decision, credential, approval, or clarification,
escalate immediately instead of spinning silently:

```bash
# Mark the current session ($WELLS_SESSION_ID) as needing human input
wells report --state needs_you --message "Need approval before running prod migration (options: apply / abort)"

# List all sessions currently waiting for human intervention
wells attention --json

# Deliver a human reply and clear the attention state back to working
wells reply <target> "apply"
```

When resuming work or finishing cleanly, keep status accurate:

```bash
wells report --state working --message "Running integration tests"
wells report --state done --message "All tests green and PR ready"
wells report --state error --message "Build failed: missing API token"
```

---

## 4. Session Hash Hygiene & Fast Revival

Binding vendor-native conversation/session IDs lets `wells` resume agents in
place across daemon restarts or machine reboots:

```bash
# Bind a native session/thread/conversation hash to a running session
wells session bind-hash <target> <native-session-hash>
# Or attach it while reporting status:
wells report --state working --session-hash <native-session-hash>

# Query persisted session history (works offline without the daemon running)
wells history --agent claude --team <team-name> --limit 20 --json

# Resume a single historical session via its adapter's native resume command
wells resume <target> --json
wells resume <target> --new-name backend-v2 --cwd /path/to/repo --json

# Revive all offline members of a team (Lead first, then Workers)
wells team revive <team-name> --json
```

Tip: Install multi-agent hooks (`wells hooks install claude|gemini|agy|codex|opencode|cursor`)
so hooks automatically extract `session_id` / `thread_id` from hook payloads and
keep `agent_session_hash` up to date.

---

## 5. Discovery, Setup & Clean Teardown

```bash
# Machine-readable OpenRPC 1.3.2 schema for all daemon JSON-RPC methods
wells schema
wells schema --compact

# Inspect registered coding-agent adapters and resume templates
wells agents ls --json

# Install or verify this skill and multi-agent hooks
wells skill status --json
wells skill install --target all
wells hooks install claude
wells hooks test --json

# Clean up finished or stuck sessions (SIGTERM -> grace -> SIGKILL, zero orphans)
wells kill <target>
wells rm <target>
wells rm --force <target>
```

---

## 6. Agent Operating Rules

1. **Always prefer `--worktree`** when spawning parallel workers in a git repo.
2. **Always use `wells wait`** instead of polling loops.
3. **Escalate early with `wells report --state needs_you --message "..."`** when blocked on human judgment or permissions.
4. **Always parse `--json`** output rather than scraping human tables.
5. **Clean up temporary sessions** with `wells kill` / `wells rm` once their results are collected.
