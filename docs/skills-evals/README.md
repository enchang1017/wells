# Wells skill evaluations (F70)

These sets follow the skill-creator workflow. They are not part of the repo's
automatic tests: running them starts real `claude -p` sessions on the user's
machine and uses their quota, so they only run after the user agrees.

- `trigger-evals.json`: 10 requests that should load the `wells` skill and 10
  near misses (plain git, shell, Rust, CI) that should not. Review the list,
  then run the description optimizer (`scripts.run_loop`) and keep the
  description with the best held-out score.
- `task-evals.json`: three tasks (parallel workers in worktrees, a worker that
  needs a person, a worker handing its result back). Run each with the
  pre-split skill (`git show 5cb1cd9:crates/wells-core/assets/skills/wells/SKILL.md`)
  and with the current folder, then compare pass rate, time and tokens in the
  eval viewer.

Status: the sets are written; no run has been recorded yet. Save each run's
results next to these files as `results-<date>.json`.
