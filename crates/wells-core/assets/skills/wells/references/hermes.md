# Using Wells From Hermes

Read this when you are a Hermes agent. It adds the Hermes details to
[external-callers.md](external-callers.md), which has the full flow and the
limits you must keep.

## Calling Wells

Run every command with your `terminal` tool:

```python
terminal(command="wells discover --json", timeout=30)
terminal(command="wells wait <target> --state done,error,blocked,exited --timeout 240 --json", timeout=300)
```

- Give the tool a longer `timeout` than the `--timeout` you give Wells, so Wells
  returns first (exit code 124) and the worker keeps running.
- If `wells` is not found, the tool's `PATH` differs from the person's shell. Ask
  for the absolute path and use it everywhere.

## Who you are

Use your Hermes profile name as the owner. For the profile `developer`:

```bash
wells run --bg --json --name developer-fix-login --cwd /path/to/worktree \
  --agent claude -l wells.owner=developer \
  -- claude "Fix the login redirect loop and commit."
wells ls -l wells.owner=developer --json
```

## What does not happen

- **Wells does not wake you.** When your turn ends, nothing tells you that a
  worker finished. Wait inside the turn, or check again at the start of the next
  one with `wells ls -l wells.owner=developer --json`.
- Output of a `wells` command is only text in your terminal tool. It is not a
  message delivered to Hermes or to the person; report results yourself.
- Do not run `hermes` commands to manage Wells, and do not start `hermes` as a
  Wells worker unless the person asks for it.

## This skill folder

Wells wrote this folder and updates it only when the person runs
`wells skill sync --target hermes --hermes-profile <name>`. Do not edit it: an
edited copy is no longer updated.

## With a collaborator identity

If the person registered your profile (`wells collab ls --json` lists it), use
`wells collab` as described in [external-callers.md](external-callers.md) instead
of `wells run`, `wells send` and `wells rm`. At the start of every turn, collect
what happened since the last one, handle it, then acknowledge it:

```bash
wells collab events --as developer --since acked --json
wells collab ack --as developer <seq>
```

Use the `next_since` value of the reply as `<seq>`.

The person may also keep `wells collab bridge --as developer --sink file:<dir>`
running. It writes one JSON file per event and acknowledges it, so read that
folder instead of `events`. Files there mean Wells wrote them, not that Hermes
received them. Neither way wakes you: without an active turn, or a schedule the
person set up, events wait.

## MCP (F86)

The person can also connect Wells as an MCP server. They run the command that
this prints; do not run it for them:

```bash
wells mcp print-config hermes --as developer --profile developer
```

Use the MCP tools for short steps inside a turn: discover, dispatch, send, read
and events. Use the `wells` CLI for everything else.

- Only the read tools exist unless the server was started with `--allow-mutate`.
- `wells_events` can wait up to 30 seconds, but only inside a turn. It cannot
  wake you; between turns, events wait as described above.
- `blocked_refused` means the worker is waiting for a person. Tell the person and
  do not retry.
- After a timeout, repeat `wells_dispatch` or `wells_send` with the same
  `client_task_id` or `client_msg_id`, so nothing is done twice.
- Results are what the worker says about itself. Check the work before you
  report it.
