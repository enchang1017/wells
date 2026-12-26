---
name: wells-issue-to-pr
description: >-
  Take a Jira issue from reading it to a local commit in its own worktree, then
  hand the pull request to the user to confirm in Wells.app. Use when started by
  `wells workflow run wells-issue-to-pr` or when asked to turn a Jira issue into a PR.
---

# Jira issue to PR

You are the lead. The issue (key, title, status, description) is under
"## Issue" below and you are already in its worktree (`<KEY>-<slug>`).

1. Read the issue and the code it touches. If the issue is unclear, ask:
   `wells report --state needs_you --message "<question>"`.
2. Implement it. Add or update tests. Run the test suite until it passes.
3. Commit locally with a message that starts with the issue key.
4. Ask Wells.app to open its Create PR confirmation:
   `wells desktop run git.create_pr`.
   This only opens the confirmation panel in the app; the user reviews and
   creates the pull request there. If the app is not running, ask the user to
   open the Git view and press Create PR….
5. If you started helper sessions, close each with `wells rm --force <name>`.
   Then report: `wells report --state done --message "<KEY> committed; PR waiting for your confirmation"`.

You must never run `git push`, `gh pr create`, `glab mr create`, or change the
Jira issue (status, assignee or comments). Those writes happen only after the
user confirms them in Wells.app.
