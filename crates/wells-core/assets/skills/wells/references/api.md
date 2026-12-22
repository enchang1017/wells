# Structured API Reference

Read this when you call the daemon or desktop JSON-RPC sockets directly, or need
exact error codes and target syntax.

## Structured API Reference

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

## Discovery & Setup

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
