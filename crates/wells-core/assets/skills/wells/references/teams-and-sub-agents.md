# Teams and Sub-Agents

Read this when you lead workers: creating a team, spawning workers in worktrees,
waiting for them, reading their screens, sending them input, and collecting
their results.

## Acting as a Cross-Agent Team Lead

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

Built-in workflows (a lead skill plus a team recipe) are described in
[workflows.md](workflows.md).

---

## Non-Polling Blocking Waits, Screen Reading & Input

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
## Sub-Agents: Spawn, Supervise, Collect

Every session gets `WELLS_SESSION_ID`, `WELLS_SESSION_ADDRESS` (short address
such as `t3`) and, for children, `WELLS_PARENT_SESSION_ID`. A session started
from inside another session becomes its child automatically; `--parent` accepts
a name, short address, or ID, and `--no-parent` opts out.

```bash
# Start a child with its task as the first message (put the task in the launch, not a later send)
wells run --bg --name fix-test --cwd /path/to/repo --task "Fix x.rs test" --json -- claude "Fix the failing test in x.rs. Report with: wells send \"\$WELLS_PARENT_SESSION_ID\" \"<result>\""
wells run --bg --name build --parent "$WELLS_SESSION_ID" --json -- cargo build

# Or launch from a template (`<cwd>/.wells/templates/<name>.md` or `~/.config/wells/templates/`)
wells template ls --json
wells template show reviewer --task "Review src/x.rs"
wells template run reviewer "Review src/x.rs only" --bg --name review --json   # check first_message.sent
wells get review --json   # first_message: {sent, status, reason}, also after a daemon restart

# Wait for all children of a parent (default states: exited,blocked,done,error)
# (exit 0 done, 1 a child failed, 2 needs you, 3 output matched, 124 timeout)
wells supervise --parent "$WELLS_SESSION_ID" --timeout-ms 600000 --json
# Wait on one agent worker: agent CLIs stay alive after a turn, so include done
wells wait fix-test --state blocked,done,error,exited --timeout 600 --json
# Return on the first child that finishes or needs you
wells supervise --parent "$WELLS_SESSION_ID" --any --json
# Wait for output such as a server becoming ready
wells supervise web --match "listening on" --timeout-ms 60000
wells supervise web --match-regex "ready in [0-9]+ms" --timeout-ms 60000
# Periodic progress while waiting
wells supervise build test --report-interval-ms 30000 --timeout-ms 900000 --json

# Stop supervised children and get proof they are gone
wells supervise-cancel --interrupt --json
```

Children report back with `wells send "$WELLS_PARENT_SESSION_ID" "<result>"`.
Wells also notifies the parent when a child turns `done` or `error`, exits, or
needs you (`<wells from="t5 worker-1" event="done">summary</wells>`; `event` is
`done`, `error`, `needs_you` or `exited`), so a lead hears about agent workers
that finish a turn without exiting. Turn notifications off with
`wells parent-notify --off`.

Message envelope: when an agent (any process with `WELLS_SESSION_ID`) runs
`wells send <t> "text"`, `wells team msg` or `wells team broadcast`, the
receiver sees `<wells from="t3 reviewer" reply="wells send t3 \"...\"">text</wells>`
(`team="..."` for team messages, `to="all"` for broadcasts). Treat it as a
message from that agent, not from the person, and answer with the `reply`
command when you finish or get stuck. `--raw` sends the text as-is. Bodies over
2000 characters or 40 lines are saved to
`<state_dir>/messages/<to>/<time>-<from>.md` and only the first line plus
`(full message: <path>)` is typed; files older than 7 days or beyond the newest
200 per receiver are pruned.

Delivery types the text first and presses Enter separately, re-pressing Enter if
the text is still in the input line. While the person has a half-typed draft,
Wells waits until they submit or clear it, at most `draft_wait_secs` (default
60) after their last key; set it in `<state_dir>/config.toml`
(`draft_wait_secs = 0` keeps only the 1.5 s quiet pause). Agent messages to a
session that needs you are refused instead of typed into its prompt.
Children never end with their parent, so clean them up explicitly (see [recovery-and-cleanup.md](recovery-and-cleanup.md)).

Use `wells deliver` for automated messages from scripts or hooks: it waits for
the person's draft like an agent `wells send`, queues FIFO,
deduplicates by `--idempotency-key`, and refuses blocked sessions unless
`--allow-while-blocked`.

```bash
wells deliver review "Also check error handling" --idempotency-key review-2 --json
wells deliver-cancel review
```
