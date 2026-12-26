---
name: wells-parallel
description: >-
  Split a task into independent subtasks, run one Wells worker per subtask in its
  own git worktree, review their diffs and merge them locally into an integration
  branch. Use when started by `wells workflow run wells-parallel` or when asked to
  parallelize an implementation across several agents.
---

# Parallel implementation

You are the team lead. Your team and the inputs are listed under "## Team" and
"## Inputs" below. Workers are not running yet: you start them.

## 1. Plan
Read the code first. Split the task into at most `workers` subtasks that touch
different files. Write the plan down (subtask, files, acceptance check). If the
task cannot be split safely, use fewer workers.

## 2. Create the integration branch
From your current branch, in a separate worktree (never change your starting branch):

```bash
git worktree add .worktrees/<team>-integration -b wells/<team>/integration
```

## 3. Start one worker per subtask
Use the worker template in the workflow folder (`templates/worker.md`) as the
first part of each task text:

```bash
wells team spawn <team> --agent <worker_agent> --worktree --name w1 --task "<worker.md text> Subtask: <subtask 1>"
```

Each worker gets `.worktrees/wells-<team>-w1` on branch `wells/<team>/w1`.

## 4. Wait for them
Wait explicitly for every state that matters:

```bash
wells supervise --parent "$WELLS_SESSION_ID" --state exited,blocked,done,error
```

or one worker at a time: `wells wait w1 --state blocked,done,error,exited --timeout 3600`.
Read a worker's report with `wells read w1 --lines 80`. Answer a blocked worker
with `wells team msg <team> w1 "<answer>"`.

## 5. Review and merge locally
For each finished worker, review `git diff <start-branch>...wells/<team>/w1`.
Ask for fixes with `wells team msg <team> w1 "<numbered issues>"` and wait again.
When it is good, merge in the integration worktree:

```bash
git -C .worktrees/<team>-integration merge --no-ff wells/<team>/w1
```

Run the full test suite in the integration worktree after each merge.

## 6. Finish
- Tell the team: `wells team broadcast <team> "Integration done, stopping."`
- Close each worker so its tab goes away: `wells rm --force w1` (workers only,
  never yourself or sessions the user started). `wells kill` would leave it
  listed as Exited.
- Then remove each worker worktree: `git worktree remove .worktrees/wells-<team>-w1`.
- Report the integration branch and one line per worker:
  `wells report --state done --message "wells/<team>/integration ready: <summary>"`.

The user decides whether to merge `wells/<team>/integration` into the starting
branch. Never push, never open a pull request, never merge into the starting branch.
