# Layout, Desktop App, History, Git, Issues and Dev Tools

Read this when you need to look at or change the Wells.app window: Spaces,
tabs, splits, panels, History, the Git view, Jira issues or Dev Tools.

## Layout: Spaces, Tabs, Splits and the Desktop App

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
