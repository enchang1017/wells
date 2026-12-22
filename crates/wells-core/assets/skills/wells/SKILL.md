---
name: wells
description: >-
  Orchestrate persistent macOS PTY sessions and cross-agent coding teams
  (Claude Code, Codex, Grok, Antigravity, Gemini, Cursor, OpenCode) via the
  `wells` CLI. Use when acting as a Team Lead or Worker to spawn isolated
  worktree agents, supervise child sessions, wait without polling, read
  screens, hand off context, escalate to humans (`needs_you`), arrange the
  Wells.app layout, clean up sessions, preserve session hashes, and revive
  historical sessions or full teams.
---

# `wells` — Cross-Agent Terminal Runtime & Team Orchestration Skill

`wells` runs persistent macOS PTY sessions inside a background daemon so coding
agents can collaborate across vendors, survive disconnects, block on real-time
state changes without polling, escalate to humans cleanly, and revive previous
conversations by native session hash.

Always pass `--json` when parsing command output programmatically.

---

## 1. Acting as a Cross-Agent Team Lead

Use `wells team` to coordinate workers from any coding agent (`claude`, `codex`,
`grok`, `agy`, `gemini`, `cursor`, `opencode`, `shell`):

```bash
# 1. Create a team (auto-binds $WELLS_SESSION_ID as Team Lead when run inside wells)
wells team create <team-name> --cwd /path/to/repo --notes "Ship feature X" --json
# Or bind a specific existing session as lead:
wells team create <team-name> --lead <session-target> --cwd /path/to/repo --json

# 2. Spawn workers in isolated git worktrees so agents never clobber each other's files
wells team spawn <team-name> \
  --agent claude \
  --name backend-dev \
  --role worker \
  --worktree \
  --task "Implement API endpoint and unit tests" \
  --json

wells team spawn <team-name> \
  --agent codex \
  --name frontend-dev \
  --worktree \
  --task "Build UI component" \
  --json

# Override the default adapter binary/args after `--` when needed:
wells team spawn <team-name> --agent gemini --name reviewer --worktree -- gemini -p "Review PR"

# 3. Inspect team hierarchy, live states, session hashes, and worktree paths
wells team status <team-name> --json
wells team ls --json

# 4. Communicate across agents (writes to target PTY + appends to team mailbox)
wells team msg <team-name> backend-dev "Schema finalized; add pagination support."
wells team broadcast <team-name> "Freeze edits; preparing final verification."

# 5. Hand off context (recent VT100 screen + git status + note) between agents
wells team handoff <team-name> \
  --from backend-dev \
  --to frontend-dev \
  --lines 40 \
  --note "API types are ready in src/types.ts; wire up client."

# 6. Change leadership, revive an entire offline team, or launch from a recipe
wells team promote <team-name> frontend-dev
wells team revive <team-name> --json
wells team up <recipe-name> --cwd /path/to/repo --json
```

### Workflows (a lead skill + a team recipe, started in one step)
Built-in workflows: `wells-parallel` (split a task across workers in worktrees, merge locally),
`wells-write-review` (implementer + reviewer rounds), `wells-bug-hunt` (competing hypotheses),
`wells-issue-to-pr` (Jira issue to a local commit; the PR is confirmed in Wells.app). A workflow
folder is a skill with `workflow.json` + `team.json` (a recipe whose members may name a
`template`); put your own in `~/.config/wells/skills/` or `<repo>/.wells/skills/` (project ones
need `wells skill trust`).

```bash
wells workflow ls
wells workflow show wells-write-review --task "Add retry to the webhook sender"
wells workflow run wells-write-review --task "Add retry to the webhook sender" --input reviewer=codex --dry-run
wells workflow run wells-bug-hunt --input symptom="Crash on save" --json
```

---

## 2. Non-Polling Blocking Waits, Screen Reading & Input

**Never poll `wells ls` or `wells read` in a `sleep` loop.** Use event-driven
blocking waits instead:

```bash
# Block until a worker needs attention, finishes, errors, or exits (exit 124 on timeout)
wells wait <target> --state blocked,done,error,exited --timeout 120 --json

# Inspect the rendered VT100 terminal screen (or raw bytes with --raw)
wells read <target> -n 80
wells read <target> -n 80 --json

# Send text (appends Enter by default; use --no-enter to omit) or special keys
wells send <target> "Proceed with option 2 and run cargo test."
wells send <target> --keys ctrl-c
wells reply <target> "y"

# Stream real-time lifecycle and status events across sessions
wells events --json
```

For standalone background processes outside a team:

```bash
wells run --bg --name build-watch --cwd /path/to/repo -- cargo test
```

---

## 3. Human Escalation (`Needs You`)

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

## 4. Session Hash Hygiene & Fast Revival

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

## 5. Sub-Agents: Spawn, Supervise, Collect

Every session gets `WELLS_SESSION_ID`, `WELLS_SESSION_ADDRESS` (short address
such as `t3`) and, for children, `WELLS_PARENT_SESSION_ID`. A session started
from inside another session becomes its child automatically; `--parent` accepts
a name, short address, or ID, and `--no-parent` opts out.

```bash
# Start a child with its task as the first message (put the task in the launch, not a later send)
wells run --bg --name fix-test --cwd /path/to/repo --task "Fix x.rs test" --json -- claude "Fix the failing test in x.rs. Report with: wells send \"\$WELLS_PARENT_SESSION_ID\" \"<result>\""
wells run --bg --name build --parent "$WELLS_SESSION_ID" --json -- cargo build

# Or launch from a template (`<cwd>/.wells/templates/<name>.md` or `~/.config/wells/templates/`)
wells template ls --json
wells template show reviewer --task "Review src/x.rs"
wells template run reviewer "Review src/x.rs only" --bg --name review --json   # check first_message.sent

# Wait for all children of a parent (default states: exited,blocked,done,error)
# (exit 0 done, 1 a child failed, 2 needs you, 3 output matched, 124 timeout)
wells supervise --parent "$WELLS_SESSION_ID" --timeout-ms 600000 --json
# Wait on one agent worker: agent CLIs stay alive after a turn, so include done
wells wait fix-test --state blocked,done,error,exited --timeout 600 --json
# Return on the first child that finishes or needs you
wells supervise --parent "$WELLS_SESSION_ID" --any --json
# Wait for output such as a server becoming ready
wells supervise web --match "listening on" --timeout-ms 60000
wells supervise web --match-regex "ready in [0-9]+ms" --timeout-ms 60000
# Periodic progress while waiting
wells supervise build test --report-interval-ms 30000 --timeout-ms 900000 --json

# Stop supervised children and get proof they are gone
wells supervise-cancel --interrupt --json
```

Children report back with `wells send "$WELLS_PARENT_SESSION_ID" "<result>"`.
Wells also notifies the parent when a child turns `done` or `error`, exits, or
needs you (`[wells] child <name> (<addr>) done: <message>`), so a lead hears
about agent workers that finish a turn without exiting. Notifications and
`wells send`/`wells deliver` type the text first and press Enter separately,
then re-press Enter if the text is still sitting in the input line, so the
report lands in the lead's conversation instead of as a draft. Delivery only
waits while a person is actively typing in that pane. Turn notifications off
with `wells parent-notify --off`.
Children never end with their parent, so clean them up explicitly (section 8).

Use `wells deliver` instead of `wells send` for automated messages to a session a
person may be typing in: it waits for the draft to go quiet, queues FIFO,
deduplicates by `--idempotency-key`, and refuses blocked sessions unless
`--allow-while-blocked`.

```bash
wells deliver review "Also check error handling" --idempotency-key review-2 --json
wells deliver-cancel review
```

---

## 6. Layout: Spaces, Tabs, Splits and the Desktop App

The daemon hosts one shared layout (Spaces, tabs, split trees and which session
each pane shows) for every client: two Wells windows or app processes see the
same Spaces and tabs, while focus, zoom, and the selected tab stay per client.
Agents read and change the layout by driving the running Wells.app; these
commands exit 3 when the app is not running and 4 when it has no open window.

```bash
wells desktop windows --json                 # windows with ids, bounds, active Space/tab
wells desktop state --json                   # Space, tab, focused pane/session, overlays
wells desktop actions --available --json     # action ids that can run right now
wells desktop run tab.new
wells desktop run pane.split_right
wells desktop run pane.split_down
wells desktop run pane.focus_left
wells desktop run pane.equalize_splits
wells desktop run space.new --param name=api
wells desktop run tab.rename --param title=review
wells desktop run session.new --param cwd=/path/to/repo   # prefills the launcher, does not start an agent
wells desktop screenshot /tmp/wells.png --redact           # masks terminal and session content
wells desktop diagnose --json                # daemon connection, desktop sockets, recent UI errors
```

`pane.close` and `tab.close` terminate the sessions in them. Sessions do not
appear in a pane because of labels; open a tab or pane and pick the session.

`tab.reopen_closed` (`⌘⌥T`) brings back the most recently closed tab or pane
with its splits and focus. Work that is still running is reattached, never
started twice. An ended agent with a provider resume id is relaunched with its
resume flag (for example `claude --resume <id>`) in the same folder, team and
role, and its archived team is un-archived. Shells, missing CLIs, deleted
folders and offline machines show a card with Start fresh, Open history and
Dismiss. The last 20 closed tabs are kept in the state directory.

```bash
wells desktop run tab.reopen_closed
```

History (`⌘Y`) opens on **All**: Wells sessions merged with Claude Code and
Codex history that the user chose to import, one row per conversation (keyed by
provider and original session id, badged "Wells" and/or the provider). Nothing
under `~/.claude` or `~/.codex` is read until a provider is enabled; Wells only
reads those folders and keeps an index (ids, titles, folders, times) in its
state directory. Previews are short and mask secrets. Resuming asks for a
Confirm click, reattaches a running copy instead of starting a second one, and
explains a missing CLI or folder. Override the folders with
`WELLS_CLAUDE_HISTORY_DIR` and `WELLS_CODEX_HISTORY_DIR`.

```bash
wells history sources --enable claude        # opt in (read-only); --disable to stop
wells history merged --provider claude --folder /path/to/repo --json
wells history show claude <session-id>       # redacted preview and resume command
wells history forget                         # delete the index, every source off
wells desktop run history.open --param query=login
wells desktop run history.resume --param provider=codex --param id=<session-id>   # asks to Confirm in Wells
```

Panel arrangement is a per-client layout (built-ins `Default`, `Focus`,
`Review`; user copies live in `~/.config/wells/layouts/*.json` and reload
automatically). Editing a built-in first saves it as "<name> Copy":

```bash
wells desktop run layout.switch --param name=Focus
wells desktop run layout.duplicate --param name=Wide
wells desktop run layout.resize --param dock=right --param size=480
wells desktop run layout.toggle_panel --param panel=quick_reply
wells desktop run layout.reset
```

Built-in panels besides `teams`, `inspector` and `quick_reply`: `spaces`
(Space → tab → pane tree), `agents` (every agent, needs-you first), `git`
(changed files of the focused folder, capped at 500), `output` (last 200
lines of the focused or pinned session) and `inbox` (notifications with read
state, kept in `<state>/inbox.json`). `Review` shows git, inbox and output.

```bash
wells desktop run panel.focus --param panel=inbox
wells desktop run inbox.open_latest        # jump to the newest unread source
wells desktop run inbox.mark_all_read
wells desktop run inbox.clear
wells desktop state --json                 # includes inbox_unread
```

Review. Every Git surface uses one folder: the team in context (its focused
member's worktree, else the team folder), else the Space folder; a session's
own cwd is never used. ⌘⇧E opens that folder in
`code`, `cursor` or `zed` (Finder otherwise) and shows the `git` panel: change
source, branch with ↑ahead ↓behind, worktrees, PR/MR and CI through the
installed `gh` or `glab` (missing CLI or login is explained, not an error),
and a unified diff of the clicked file. Sidebar teams show `main ↑2 ↓1`.
Wells stores no tokens.

```bash
wells desktop run git.open_in_editor                     # same as ⌘⇧E
wells desktop run git.open_in_editor --param path=/path/to/repo
wells desktop run git.show_diff --param file=README.md
wells desktop run git.open_pr                            # opens the PR/MR in the browser
wells desktop state --json                               # git_branch and review
```

Git view (F66, graph-first since F67). ⌘⇧G, the team header's `Git` tab,
the top-right git icon (badge = changed files) or "Open full Git view" in the
`git` panel show one screen: a ref sidebar (local branches with ↑↓ and HEAD,
remote branches by remote, tags, stashes, worktrees, a filter box), a commit
graph for every branch or the current one (colored lanes, ref pills, a WIP
row when the tree is dirty, ⌘F or `/` search, ↑/↓ to move, ↩ to open, Esc to
back out) and a detail panel (the WIP row stages per file or hunk and commits
with summary + description, amend and ⌘↩; a commit shows author, date, full
sha, parents and changed files; a file opens its diff in place of the graph,
unified or side by side). Right-click a commit, branch, stash or tag for
checkout, branch/tag here, cherry-pick, revert, reset, merge, rebase, rename,
push, compare and delete. A stopped merge, rebase, cherry-pick or revert shows
a banner with Continue / Abort / Skip; conflicted files offer Ours, Theirs,
Resolved and Editor. The toolbar has Undo (last commit, only when unpushed),
Pull ▾ (fast-forward only, rebase, fetch all), Push, Fetch, Branch, Stash,
Pop and Open/Create PR with the PR state. Nothing touches a remote on its
own. Push, PR/MR creation, tag push and remote branch deletion always show a
preview and run only when the person clicks Confirm in the app; `wells
desktop run` only opens that dialog. Discard, branch and tag delete, stash
drop, every reset, undo, detached checkout, rebase, Use ours/theirs and Abort
or Skip also wait for a Confirm click; a hard reset needs a second click.
Wells never force-pushes and git never prompts for passwords; on an auth
failure run the same git command once in a terminal.

```bash
wells desktop run git.open_view                          # same as ⌘⇧G
wells desktop run git.stage --param file=README.md      # omit file to stage everything
wells desktop run git.unstage
wells desktop run git.commit --param message="Fix the parser"
wells desktop run git.commit --param amend=true          # keeps the last message unless one is given
wells desktop run git.switch_branch --param branch=origin/feature
wells desktop run git.create_branch --param name=AB-12-login
wells desktop run git.stash --param message=wip
wells desktop run git.stash_pop --param index=0
wells desktop run git.fetch
wells desktop run git.pull                               # fast-forward only
wells desktop run git.push                               # preview; Confirm in the app
wells desktop run git.create_pr                          # form; Confirm in the app
wells desktop run git.select_commit --param sha=1a2b3c4
wells desktop run git.log_scope --param scope=current    # or all
wells desktop run git.search --param query=parser
wells desktop run git.show_changes                       # Changes mode: stage, diff, commit
wells desktop run git.show_graph                         # Graph mode (default)
wells desktop run git.cherry_pick --param sha=1a2b3c4
wells desktop run git.revert --param sha=1a2b3c4
wells desktop run git.merge --param branch=feature
wells desktop run git.rebase --param onto=main           # Confirm in the app
wells desktop run git.reset --param sha=1a2b3c4 --param mode=soft   # Confirm in the app
wells desktop run git.undo_commit                        # Confirm in the app
wells desktop run git.checkout_commit --param sha=1a2b3c4           # Confirm in the app
wells desktop run git.create_tag --param name=v2
wells desktop run git.push_tag --param name=v2         # Confirm in the app
wells desktop run git.delete_tag --param name=v2       # Confirm in the app
wells desktop run git.rename_branch --param name=old --param new_name=new
wells desktop run git.delete_remote_branch --param branch=origin/old  # Confirm in the app
wells desktop run git.pull_rebase
wells desktop run git.fetch_all
wells desktop run git.resolve --param file=Makefile      # side=ours|theirs asks in the app
wells desktop run git.continue                           # abort and skip ask in the app
wells desktop run git.abort
wells desktop run git.skip
```

Issues (Jira; F58). ⌘⇧J opens the picker: your open issues, text or key
search, and a detail view. Start creates a `<KEY>-<slug>` worktree from the
Space folder (local git only, never pushes) and starts the agent with the
issue as its first message (a project or personal `issue` template wraps
it). Assign, transition and comment always show a preview and are sent only
when the person clicks Confirm in the app; agents cannot write to Jira. Teams
whose branch contains a key show `KEY · title · status`. Reads prefer a
logged-in `acli`; the token lives in the macOS Keychain, never in a file.

```bash
printf '%s\n' "$JIRA_TOKEN" | wells jira login --url https://your-site.atlassian.net --email you@example.com
printf '%s\n' "$JIRA_PAT" | wells jira login --url https://jira.example.com --flavor dc
wells jira status --json
wells jira logout
wells desktop run issues.open --param query=AB-12        # same as ⌘⇧J
wells desktop run issues.start --param key=AB-12
wells desktop run issues.open_in_browser                 # issue of the focused branch
wells desktop state --json                               # issue
```

Dev Tools (F57). ⌘⇧K opens a read-only page: Kubernetes (contexts with the
current one starred, namespaces, pods, deployments, services, Secret names
only, recent events, describe and pod logs), Local services (listening TCP
ports, Docker containers), Resources (CPU, memory, disk, the process tree of
each Wells session) and Logs & traces (Wells logs, saved log files and trace
links). `kubectl` and `docker` never run until the person enables that source;
only `get`, `describe`, `logs` and `config get-contexts`/`current-context`
(or `docker ps`/`logs`/`inspect`) are allowed, a context is passed per call
and kubeconfig is never changed. Output is redacted (env values, Secret data,
tokens, `password=`). Links only open in the browser.

```bash
wells desktop run devtools.open --param section=kubernetes   # same as ⌘⇧K
wells desktop run devtools.enable_source --param source=kubernetes
wells desktop run devtools.select --param context=dev --param namespace=web
wells desktop run devtools.logs --param source=pod --param name=api-1 --param follow=true
wells desktop run devtools.describe --param kind=pod --param name=api-1
wells desktop run devtools.logs --param source=wells --param filter=error
wells desktop run devtools.add_entry --param name=traces --param url=http://localhost:16686/search
wells desktop run devtools.open_link --param name=traces
wells desktop run devtools.cancel
wells desktop state --json                               # devtools
```

---

## 7. Notifications & Attention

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

## 8. Cleanup

```bash
wells kill <target>                 # SIGTERM -> grace -> SIGKILL on the process group
wells kill <target> --force         # SIGKILL now
wells rm <target>                   # remove an exited session from the registry
wells rm --force <target>           # kill and remove in one step
wells kill --all                    # end every running session on this daemon (yours and the user's)
wells ls --running --json           # confirm what is still alive
```

Only kill or remove sessions you started. Prefer `wells kill <target>` over
`--all`. Teams: when the last member of a team exits, Wells.app archives the
team (it disappears from the sidebar and `wells team ls`; History can revive
it). Without the app running, the team stays listed until revived or used again.

---

## 9. Structured API Reference

- `wells schema` prints the daemon's OpenRPC 1.3.2 document (`--compact` for one
  line). It covers every JSON-RPC method on the daemon socket, including
  `session.spawn`, `session.supervise`, `session.deliver`, `layout.get`,
  `layout.update {base_revision, document}` (conflict error `-32007` returns the
  current revision) and `layout.watch {since_revision, timeout_ms}`.
- The desktop app serves its own NDJSON JSON-RPC socket per process
  (`desktop-<pid>.sock` next to the daemon socket) with `desktop.ping`,
  `desktop.windows`, `desktop.state`, `desktop.actions`,
  `desktop.run_action {action_id, params}`, `desktop.capture {redact}` and
  `desktop.diagnostics`; the CLI's `desktop` subcommands wrap all of them. Errors:
  `-32020` no window, `-32021` window not found, `-32022` unknown action,
  `-32023` action unavailable, `-32024` invalid params, `-32025` window
  unresponsive, `-32026` action failed.
- Targets accept a short address (`t3`), a name, an exact ID, or a unique ID
  prefix, optionally prefixed with `<machine>:`.
- Migrating from Herdr (`hc`)? See `docs/herdr-migration.md` in the Wells repo
  for the command map and known gaps.

---

## 10. Discovery & Setup

```bash
wells schema
wells schema --compact
wells agents ls --json
wells skill ls --json
wells skill status --json
wells skill sync --dry-run
wells skill sync --only wells
wells hooks install claude
wells hooks test --json
wells server status
```

Skills live in `~/.config/wells/skills/<name>/` (personal) and `<repo>/.wells/skills/<name>/` (project). `wells skill sync` copies them into each agent's skills folder and marks every folder it writes with `.wells-managed.json`; folders without that marker are never changed or deleted, even with `--force`. Project skills sync only after the user reviews them with `wells skill show <name>` and runs `wells skill trust <name> --sha <prefix>`; never trust a project skill on the user's behalf. Names `wells` and `wells-*` are reserved for built-in skills. `wells skill install` remains an alias for `wells skill sync --only wells`.

---

## 11. Agent Operating Rules

1. **Always prefer `--worktree`** when spawning parallel workers in a git repo.
2. **Always use `wells wait` / `wells supervise`** instead of polling loops.
3. **Put the task in the launch** (`wells run ... -- <agent> "<task>"` or `wells template run`), not in a later send.
4. **Escalate early with `wells report --state needs_you --message "..."`** when blocked on human judgment or permissions.
5. **Always parse `--json`** output rather than scraping human tables.
6. **Clean up sessions you started** with `wells kill` / `wells rm` once their results are collected; never touch the user's sessions.
