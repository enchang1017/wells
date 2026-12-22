# Workflows

Read this when a request matches a whole multi-agent routine (parallel
implementation, write + review, bug hunt, Jira issue to PR) instead of a single
spawn. A workflow is a lead skill plus a team recipe, started in one step.

## Built-in workflows

| Workflow | What it does | Inputs |
| --- | --- | --- |
| `wells-parallel` | Split a task across workers in separate worktrees, then merge locally into an integration branch | `task` (required), `workers` (1-6, default 3), `worker_agent` |
| `wells-write-review` | Implementer writes, reviewer reviews, repeat for a few rounds | `task` (required), `implementer`, `reviewer`, `max_rounds` |
| `wells-bug-hunt` | Investigators test competing hypotheses and report evidence | `symptom` (required), `hypotheses` (2-5), `agents` |
| `wells-issue-to-pr` | Jira issue to a local commit; the PR is confirmed in Wells.app | `issue` (required, e.g. `AB-123`) |

## Running one

```bash
wells workflow ls
wells workflow show wells-write-review --task "Add retry to the webhook sender"
wells workflow run wells-write-review --task "Add retry to the webhook sender" --input reviewer=codex --dry-run
wells workflow run wells-bug-hunt --input symptom="Crash on save" --json
wells workflow run wells-parallel --task "Split the parser and the printer" --input workers=2
```

`--task <text>` is short for `--input task=<text>`. Use `--dry-run` first to
see the team, the worktrees and the first messages without starting anything.
The lead of a started workflow receives the workflow skill text, the inputs and
the team as its first message; workers get their template plus their task.

## Your own workflows

A workflow folder is a skill with `workflow.json` + `team.json` (a recipe whose
members may name a `template`). Put your own in `~/.config/wells/skills/` or
`<repo>/.wells/skills/`. Project workflows only run after the user reviews them
with `wells skill show <name>` and runs `wells skill trust <name> --sha <prefix>`;
never trust one on the user's behalf. Names `wells` and `wells-*` are reserved
for built-in skills.

```bash
wells skill ls --workflows --json
wells team up <recipe-name> --cwd /path/to/repo --json
```

While a workflow runs, lead it like any team: see
[teams-and-sub-agents.md](teams-and-sub-agents.md) for waiting, reading and
collecting results.
