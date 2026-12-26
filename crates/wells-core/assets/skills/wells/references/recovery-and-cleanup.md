# Recovery, Notifications and Cleanup

Read this when you need a person (`needs_you`), when you report status, when
you bind or revive native session hashes, and when you clean up sessions.

## Human Escalation (`Needs You`)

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

## Session Hash Hygiene & Fast Revival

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
## Notifications & Attention

- The daemon posts a macOS notification when a session turns `needs_you`
  (blocked) or `error`; set `WELLS_NOTIFY_ON_DONE=1` to also notify on `done`.
  `WELLS_DISABLE_NOTIFICATIONS=1` silences them (tests, CI).
- `wells report --state needs_you --message "..." --choice y --choice n` puts
  the session in the Needs You inbox with suggested replies.
- `wells attention --json` lists sessions waiting for a person, oldest first;
  `wells attention --team <team>` narrows it.
- `wells reply <target> "<text>"` answers and moves the session back to working.
- `wells events --json --target <target>` streams status changes as NDJSON.
- Never answer a permission prompt for the user: read the screen, then ask.

---

## Cleanup

```bash
wells kill <target>                 # SIGTERM -> grace -> SIGKILL on the process group
wells kill <target> --force         # SIGKILL now
wells rm <target>                   # remove an exited session from the registry
wells rm --force <target>           # kill and remove in one step
wells kill --all                    # end every running session on this daemon (yours and the user's)
wells ls --running --json           # confirm what is still alive
```

When you are done with a child (its result read, its work merged), close it
with `wells rm --force <target>`: the session and its tab disappear. Use
`wells kill <target>` only when the person should still be able to read or
revive it; it stays listed as Exited. Close a worker before deleting its
worktree.

Only kill or remove sessions you started. Prefer `wells kill <target>` over
`--all`. Teams: when the last member of a team exits, Wells.app archives the
team (it disappears from the sidebar and `wells team ls`; History can revive
it). Without the app running, the team stays listed until revived or used again.
