---
name: wells-bug-hunt
description: >-
  Investigate a bug with competing, falsifiable hypotheses, one read-only
  investigator per hypothesis, and declare the root cause from evidence. Use when
  started by `wells workflow run wells-bug-hunt` or when asked to hunt a bug with
  several agents.
---

# Bug investigation

You are the team lead. The symptom and inputs are listed under "## Inputs" below.

1. Reproduce or locate the symptom yourself first. Read the code paths involved.
2. Write `hypotheses` falsifiable hypotheses. Each names the suspected cause and
   the evidence that would confirm or refute it.
3. Start one investigator per hypothesis, rotating over the `agents` list. Put
   the text of `templates/investigator.md` and the path of
   `references/evidence-report.md` (both in the workflow folder) in each task:

   ```bash
   wells team spawn <team> --agent codex --worktree --name h1 --task "<investigator.md text> Hypothesis: <h1>. Report format: <workflow folder>/references/evidence-report.md"
   ```

4. Wait for all of them:

   ```bash
   wells supervise --parent "$WELLS_SESSION_ID" --state exited,blocked,done,error
   ```

   Read each report with `wells read h1 --lines 80`.
5. Compare the evidence. Declare the root cause only when one report confirms it
   with reproducible evidence; otherwise form new hypotheses and repeat.
6. Close each investigator so its tab goes away (`wells rm --force h1`; only the
   investigators you started), then remove their worktrees
   (`git worktree remove .worktrees/wells-<team>-h1`), then report and ask
   before fixing anything:
   `wells report --state needs_you --message "Root cause: <cause>. Fix it?" --choice yes --choice no`.

Investigators never fix the bug. Never push or open a pull request.
