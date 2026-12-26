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
