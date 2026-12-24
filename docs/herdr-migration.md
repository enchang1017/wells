# Herdr to Wells migration map

This table maps the Herdr operations an agent or script commonly uses (`hc` from
herdr-core 0.1.23 and `herdr-app` 0.1.21) to the Wells CLI. Every **supported** or
**partial** row is exercised by a script in [`examples/herdr-compat/`](../examples/herdr-compat/),
and every **unsupported** row is either asserted to be rejected by the real CLI or
printed by a script as a known gap. `crates/wells-cli/tests/herdr_compat_cli.rs` runs
each script against an isolated `TestSandbox` daemon and checks that every operation
the scripts print is listed here, so the table cannot silently drift.

Status meanings:

- **supported**: the same outcome is available; the command name or flags may differ.
- **partial**: a close equivalent exists but behaves differently (see Notes).
- **unsupported**: Wells has no equivalent today.

Run the scripts yourself (they refuse to touch the default daemon socket):

```bash
cargo build -p wells-cli
WELLS=$PWD/target/debug/wells sh examples/herdr-compat/run-all.sh
```

## Terminals

| Herdr operation | Wells command | Status | Notes | Script |
| --- | --- | --- | --- | --- |
| `hc run <cmd>` | `wells run -- <cmd>` | supported | Streams output and returns the command's exit code. | 01 |
| `hc run --bg --name` | `wells run --bg --name <n> --json -- <cmd>` | supported | JSON returns `session.address` (`t1`, `t2`, ...). | 01 |
| `hc ls` | `wells ls --running` | supported | | 01 |
| `hc ls --all` | `wells ls` | supported | Exited sessions stay listed until `wells rm`. | 01 |
| `hc get <t>` | `wells get <t> --json` | supported | Includes `first_message`; falls back to the saved record after a daemon restart. | 01 |
| `hc label <t> k=v` | `wells label <t> set k=v` | supported | Filter with `wells ls -l k=v`. | 01 |
| `hc read <t> --lines N` | `wells read <t> -n 50` | supported | `--raw` returns ring-buffer bytes. | 01 |
| `hc send <t> <text>` | `wells send <t> <text>` | supported | `--no-enter` omits Enter. | 01 |
| `hc keys <t> <keys>` | `wells send <t> --keys <k1,k2>` | supported | Key names use `-`: `ctrl-c`, `up`, `enter`. | 01, 08 |
| `hc keys <t> ctrl+c` | `wells send <t> --keys ctrl-c` | supported | | 01 |
| `hc interrupt <t>` | `wells send <t> --keys ctrl-c`, then `wells wait <t>` | partial | No report of what the interrupt did. | 08 |
| `hc events` | `wells events --json` | supported | NDJSON; `--target` filters one session. | 01 |
| `hc rm <t>` | `wells rm <t>` | supported | | 01 |
| `hc attach <t>` | `wells attach <t>` | supported | Interactive, detach with Ctrl+\\; covered by `attach_cli.rs`, not by a script. | - |
| `hc run --timeout S` | `wells exec --timeout-ms 5000 -- <cmd>` | partial | Wells ends the command at the deadline (exit 124) instead of leaving it running. | 08 |
| `hc run --rm` | `wells rm <t>` after collecting the result | unsupported | No auto-remove on exit. | 08 |

## Agents, children and waiting

| Herdr operation | Wells command | Status | Notes | Script |
| --- | --- | --- | --- | --- |
| `hc run --bg --parent <t>` | `wells run --bg --parent <t>` | supported | Accepts a name, short address or ID; defaults to `$WELLS_SESSION_ID`. | 02 |
| `hc send $HC_TERMINAL_ID` | `wells send "$WELLS_PARENT_SESSION_ID" <text>` | supported | Wells injects `WELLS_SESSION_ID`, `WELLS_SESSION_ADDRESS` and `WELLS_PARENT_SESSION_ID`; from a session the text arrives as `<wells from="t2 name" reply="...">text</wells>` (`--raw` to skip). | 02 |
| `hc wait <t>` | `wells wait <t> [--state exited] [--timeout 30]` | supported | Defaults to `blocked,done,error,exited`; exit 124 on timeout. | 02 |
| `hc wait --children all` | `wells supervise --parent <t>` | supported | Exit 0 all completed, 1 a child failed, 2 needs you, 124 timeout. | 02 |
| `hc wait --children any` | `wells supervise --parent <t> --any` | supported | Explicit targets also work: `wells supervise a b --any`. | 02 |
| `hc wait --children all\|any` | `wells supervise --parent <t> [--any]` | supported | The `--children` spelling is rejected. | 08 |
| `hc wait <t> --output X` | `wells supervise <t> --match X` | partial | Exit 3. Matches text already on screen as well as new output; `--match-regex` for patterns. | 02, 08 |
| `hc parent notes` | `wells parent-notify <t> --on` | supported | On by default, delivered through draft protection; `--off` injects nothing. | 02 |
| `hc run --outlive-parent` | default behaviour | partial | Wells never ends children with their parent, so there is no opt-in flag and no cascading cleanup. | 02, 08 |
| `hc send --wait <t> <text>` | `wells send <t> <text>; wells wait <t>` | partial | No combined send-and-wait. | 08 |
| `hc templates` | `wells template ls` | supported | Templates live in `<cwd>/.wells/templates` or `~/.config/wells/templates`. | 04, 08 |
| `hc run <template> <task>` | `wells template run <name> <task> --bg` | supported | JSON reports `first_message.sent`, as in Herdr. | 04 |
| `cleanup children` | `wells rm --force <t>` per child | supported | Children are not removed with their parent. | 02 |
| `hc ls --all history` | `wells history` | supported | Reads the state directory directly; works with the daemon stopped. | 04 |
| `provider session history (⌘Y)` | `wells history merged`, `wells history sources --enable claude`, `wells desktop run history.open` | partial | Claude Code and Codex only, after opting in per provider (ADR-0043). Wells reads their folders read-only, keeps an index, merges it with its own records by provider and session id, and shows redacted previews. Resume needs a Confirm click in the app; `wells history show` prints the resume command. | - |

## Status, attention and notifications

| Herdr operation | Wells command | Status | Notes | Script |
| --- | --- | --- | --- | --- |
| `OSC 7501 blocked status` | `wells report --state needs_you` or the agent's OSC 7501 hook | supported | `wells hooks install claude` wires hooks that report status automatically. | 03 |
| `blocked terminals list` | `wells attention --json` | supported | Oldest first, with reason and suggested choices. | 03 |
| `hc send refuses blocked` | `wells deliver <t> <text>` | supported | Refuses a blocked session unless `--allow-while-blocked`. | 03 |
| `hc send (draft-safe)` | `wells deliver <t> <text> [--idempotency-key K]` | supported | Waits for the user's draft to go quiet, queues FIFO, deduplicates. | 03 |
| `answer a blocked agent` | `wells reply <t> <text>` | supported | Returns the session to `working`. | 03 |
| `status done` | `wells report --state done`, `wells wait <t> --state done` | supported | | 03 |
| `herdr-app inbox toast (~/.config/herdr-app/inbox/*.json)` | none | unsupported | The daemon posts macOS notifications when a session turns `needs_you` or `error` (`done` with `WELLS_NOTIFY_ON_DONE=1`), and Wells.app keeps them in its `inbox` panel (`wells desktop run inbox.open_latest`); there is no API for arbitrary toasts. | 03 |

## Recovery, files, machines and API

| Herdr operation | Wells command | Status | Notes | Script |
| --- | --- | --- | --- | --- |
| `hc keep <t> / run --keep` | `wells preserve <t> --on`, `wells run --preserve` | supported | `--resume-cmd` sets a trusted resume command. | 04 |
| `hc keep <t>` | `wells preserve <t> --on` | supported | The `keep` spelling is rejected. | 08 |
| `hc keep recovery` | `wells recover [--dry-run]` | supported | | 04 |
| `hc exec <cmd>` | `wells exec -- <cmd>` | supported | Exact stdout, stderr and exit code; `--machine <alias>` for remote. | 05 |
| `hc file write\|read` | `wells file write`, `wells file read` | supported | | 05 |
| `hc file edit --old --new` | `wells file replace <path> --old <text> --new <text>` | supported | Exit 3 `target_not_found` when the text is absent. | 05 |
| `hc put <t> <file>` | `wells file send <src> <dest> [--machine <alias>]` | partial | Targets a machine path, not a terminal's directory. | 08 |
| `hc machine ls` | `wells machine ls` | supported | `wells machine add`, `discover`, `login`, `rename`, `rm`, `check`, `upgrade` also exist. | 05 |
| `hc run --on <machine>` | `wells exec --machine <alias>` | unsupported | No remote PTY spawn from the CLI; only non-interactive `exec`. The app opens shells in a Space bound to a machine (F44). | 08 |
| `hc schema` | `wells schema` | supported | OpenRPC 1.3.2, including `layout.get`, `layout.update`, `layout.watch`. | 05 |
| `hc server status` | `wells server status` | supported | | 05 |
| `hc server restart` | `wells server stop; wells server start` | partial | | 08 |
| `hc connect` | `wells transport stdio` | partial | Wells framing, not the hc API. | 08 |
| `hc update` | none | unsupported | Reinstall the signed release (ADR-0027). | 08 |

## Cleanup and teams

| Herdr operation | Wells command | Status | Notes | Script |
| --- | --- | --- | --- | --- |
| `hc kill <t>; hc rm <t>` | `wells kill <t>; wells rm <t>` | supported | SIGTERM, grace, SIGKILL on the process group. | 06 |
| `kill and remove in one step` | `wells rm --force <t>` | supported | Plain `wells rm` refuses a running session. | 06 |
| `end every terminal` | `wells kill --all` | supported | | 06 |
| `team lifecycle` | `wells team create`, `wells team spawn`, `wells team status` | partial | The App archives a team when its last member exits (ADR-0029 amendment); the CLI alone keeps it listed in `wells team ls`. | 06 |

## Layout and the desktop app (`herdr-app`)

| Herdr operation | Wells command | Status | Notes | Script |
| --- | --- | --- | --- | --- |
| `herdr-app status` | `wells desktop state --json` | supported | Needs Wells.app running; covered by `desktop_cli.rs`. | 07 |
| `herdr-app commands` | `wells desktop actions --available --json` | supported | Needs Wells.app running; covered by `desktop_cli.rs`. | 07 |
| `herdr-app do tab.new` | `wells desktop run tab.new` | supported | Needs Wells.app running. | - |
| `herdr-app reopen closed tab (⌘⌥T)` | `wells desktop run tab.reopen_closed` | partial | Restores splits and focus, reattaches running work and resumes ended agents by their provider resume id (ADR-0042). Ended shells and ended remote sessions only offer Start fresh. Needs Wells.app running. | - |
| `herdr-app do pane.split` | `wells desktop run pane.split_right` or `pane.split_down` | supported | Needs Wells.app running. | - |
| `herdr-app do pane.focus --pane <id>` | `wells desktop run pane.focus_left` (`_right`, `_up`, `_down`) | partial | Directional focus only; no focus by pane id or terminal. | - |
| `herdr-app without a running app` | `wells desktop windows` | supported | Exit 3 with `Wells.app is not running`. | 07 |
| `diagnose the app` | `wells desktop diagnose` | supported | Lists the daemon socket and desktop sockets even without the app. | 07 |
| `herdr-app do layout.resize --id <pane> --weight N` | `wells desktop run pane.grow_split`, `pane.shrink_split`, `pane.equalize_splits` | unsupported | Only the focused split can grow, shrink or equalize; no weights. | 07 |
| `herdr-app do terminal.keep --terminal <t> --place right` | none | unsupported | No CLI action mounts an existing session into a new pane. | 07 |
| `hc run --label herdr.space=<id> --label herdr.tab=<id>` | none | unsupported | Labels do not place sessions; open panes with `wells desktop run tab.new` or `session.new`. | 07 |
| `pane mods (--mod change-radar)` | none | unsupported | Not implemented. | 07 |
| `herdr-app open in editor (⌘⇧E)` | `wells desktop run git.open_in_editor` | supported | Opens the focused folder in `code`, `cursor` or `zed` (Finder otherwise); the `git` panel shows branch ↑↓, worktrees, file diffs and PR/MR and CI from `gh`/`glab`; `wells desktop run git.open_view` (⌘⇧G) opens the graph-first Git view (ref sidebar, commit graph for all branches, stage, hunks, commit, right-click checkout/cherry-pick/revert/reset/merge/rebase/tags, merge and rebase conflicts with Continue/Abort, fetch/pull, push and PR/MR after a Confirm click). Needs Wells.app running. | - |
| `herdr-app issues (⌘⇧J)` | `wells desktop run issues.open`, `wells jira login` | partial | Jira Cloud and Data Center only (GitHub/GitLab issues unsupported). Start makes a `<KEY>-<slug>` worktree and passes the issue as the agent's first message; assign, transition and comment need a Confirm click in the app. Needs Wells.app running. | - |
| `herdr-app dev tools (⌘⇧K)` | `wells desktop run devtools.open`, `wells desktop run devtools.enable_source --param source=kubernetes` | partial | Read-only (ADR-0044): Kubernetes through your `kubectl` (get, describe, logs; contexts per call, kubeconfig untouched), listening ports, Docker (`ps`, `logs`, `inspect`), CPU/memory/disk and per-session process trees, Wells logs and saved trace links. Kubernetes and Docker stay off until enabled; output is redacted; no exec, port-forward, scale or delete. Needs Wells.app running. | - |
| shared layout between windows | `layout.get`, `layout.update`, `layout.watch` (JSON-RPC) | supported | Every client of one daemon shares Spaces, tabs and splits (ADR-0030); no CLI wrapper. | 05 |

## Moving your setup (`wells migrate`)

`wells migrate herdr` reads Herdr's files and prints a plan in which every item is
`import`, `already present`, `conflict` or `unsupported` with a reason (ADR-0045). It writes
nothing until `--apply`, never changes Herdr's directories, and skips conflicts unless
`--overwrite` (the old copies are kept). `wells migrate rollback` undoes exactly what the last
apply changed; files you edited since are kept unless `--force`. In the app the same plan is in
Settings › Workspace › Import from Herdr… (`wells desktop run migrate.herdr_preview`), and
apply and undo need a Confirm click. The step-by-step check for your own machine is
[`herdr-acceptance.md`](./herdr-acceptance.md).

| Herdr operation | Wells command | Status | Notes | Script |
| --- | --- | --- | --- | --- |
| `herdr-core templates (~/.config/herdr-core/templates/*.md)` | `wells migrate herdr --only templates --apply` | supported | Become Wells Markdown templates; `command` becomes an argv list (a leading `VAR=value` runs through `/usr/bin/env`). Commands with shell syntax are unsupported. | - |
| `herdr-core config.toml` | `wells migrate herdr --only settings` | partial | `notes = true` is already the Wells default. `notes = false`, `draft_wait`, `shell`, `restore_screen` and `wait_timeout` have no global Wells setting; the plan names the per-command flag instead. | - |
| `herdr-app settings.json` | `wells migrate herdr --only settings --apply` | partial | `font`, `font_size` (10–24 px) and `sounds.enabled` go to Wells preferences; zoom, themes, colors, line height and the rest are unsupported. | - |
| `herdr-app keys.json` | `wells migrate herdr --only keys --apply` | partial | `global` and `terminal` shortcuts for commands Wells has go to `keymap.json`, one shortcut per action; `send:`, `layout:` and `mod:` sections, named-argument commands and keys such as PageUp are unsupported. | - |
| `herdr-app spaces` | `wells migrate herdr --spaces-from herdr-spaces.json --apply` | partial | Save them with `herdr-app ls > herdr-spaces.json`. Each local Space becomes a Wells Space on the same folder with one empty pane, written through the daemon's shared layout (open Wells.app once first). Remote Spaces are unsupported. | - |
| `herdr live terminals` | none | unsupported | Running PTYs are never migrated; their programs keep running in Herdr. | - |

## Summary

| Status | Rows |
| --- | --- |
| supported | 51 |
| partial | 18 |
| unsupported | 9 |
