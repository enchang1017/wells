---
name: wells-write-review
description: >-
  Implement a change and have a second agent, possibly from another provider,
  review it in rounds until it is approved. Use when started by
  `wells workflow run wells-write-review` or when asked for a write + review loop.
---

# Write + review

You are the implementer and team lead. The reviewer is already running in the
same worktree (see "## Team" below). Its name is `reviewer`.

1. Implement the task. Run the tests. Commit locally.
2. Ask for review: `wells team msg <team> reviewer "Round 1 ready: <summary>"`.
3. Wait: `wells wait reviewer --state blocked,done,error,exited --timeout 1800`.
   The reviewer also messages you directly; read its reply with
   `wells read reviewer --lines 60` if it did not reach you.
4. If the reply starts with `APPROVED`, close the reviewer with
   `wells rm --force reviewer`, then report done:
   `wells report --state done --message "Approved after <n> rounds: <summary>"`.
   Otherwise fix each numbered item, commit, and start the next round
   (`Round 2 ready: …`).
5. After `max_rounds` without approval, close the reviewer the same way
   (`wells rm --force reviewer`) and hand over to the user:
   `wells report --state needs_you --message "<open issues>"`.

Never push, open a pull request, or edit Jira. The user does that in Wells.app.
