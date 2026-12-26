# Using Wells From Outside a Wells Session

Read this when you are an agent that is **not** running inside Wells (your
environment has no `WELLS_SESSION_ID`) and you want Wells to run a worker for
you: discover, launch, wait, read back, verify, clean up.

## What is different for you

- You have no session of your own, so nothing is pushed to you: no worker
  report, no `<wells …>` envelope, no notification. You find out by waiting.
- Text you `send` arrives as if a person typed it. Say who you are in the task.
- Pick one short owner name, for example your profile name, and use it for every
  session you start: as the name prefix and as the label `wells.owner`.

## 1. Discover

```bash
wells discover --json
```

- Read-only. It never starts the daemon and exits 0 when the daemon is down
  (`daemon.running` is `false` and `sessions` is empty).
- `daemon.compatible` is `false` when the running daemon speaks another protocol
  version. Stop and pass `daemon.hint` to the person.
- `daemon.hint` with `compatible` `true` means only the build differs. Carry on
  and mention the hint to the person.
- A hint may suggest restarting the daemon. That is for the person to do: a
  restart ends sessions that are not yours.
- `caller.in_wells_session` is `true` when you do run inside Wells; then follow
  the main skill instead of this file.
- `agents` says which agent CLIs are on your `PATH`.
- If the shell cannot find `wells`, ask the person for its absolute path.

## 2. Launch one worker per task

Give each worker its own git worktree that you created, and put the whole task
in the launch:

```bash
git worktree add ../wt-fix-login -b fix-login
wells run --bg --json --name friday-fix-login --cwd ../wt-fix-login \
  --agent claude -l wells.owner=friday \
  -- claude "Fix the login redirect loop. Run the tests. Commit on this branch. Write a summary to REPORT.md."
```

Keep `session.id` from the JSON and use it as the target from here on. `wells run`
starts the daemon when it is not running.

## 3. Wait

```bash
wells wait <target> --state done,error,blocked,exited --timeout 600 --json
```

| Result | What to do |
| --- | --- |
| `done` | Read back and verify (steps 4 and 5) |
| `error` or `exited` | Read the screen and logs, then decide or tell the person |
| `blocked` | The worker needs a person. Tell them what it asks and wait |
| exit code 124 | Timed out and the worker is still running. Wait again |

Never loop on `sleep`. Keep `--timeout` below the time limit of the tool you run
the command with.

**Never answer a permission prompt.** When a worker is `blocked`, do not use
`wells reply` or `wells send` to get past it. Only the person may approve.

## 4. Read back

```bash
wells read <target> -n 80
wells logs <target> --json
```

For long results ask the worker to write a file in its worktree, then read that
file. Send a follow-up with `wells send <target> "Also cover the empty case"`
and wait again.

## 5. Verify it yourself

The worker's own summary is a claim, not proof. In the worktree, look at
`git log` and `git diff`, and run the tests yourself before you report success.

## 6. Clean up

```bash
wells ls -l wells.owner=friday --json
wells rm --force <target>
```

Close the session before you remove its worktree.

## Limits you must keep

- Touch only sessions that carry your `wells.owner` label. Never send to, read,
  kill or remove any other session: they belong to the person or another agent.
- Never use `wells kill --all`, and never stop or restart the daemon.
- Nothing enforces these limits for you today. They are yours to keep.
