# Writing Wells Extensions

Extensions add panels and actions to the Wells desktop app. Each extension is a separate
program that Wells runs inside a macOS `sandbox-exec` sandbox and talks to over
newline-delimited JSON on stdin/stdout. Design and threat model:
[ADR-0035](adr/ADR-0035-sandboxed-extension-panels.md).

A working sample lives in [`examples/extensions/hello`](../examples/extensions/hello).

## Install and approve

```bash
mkdir -p ~/.config/wells/extensions
cp -R examples/extensions/hello ~/.config/wells/extensions/hello
wells ext list
wells ext inspect hello
wells ext approve hello
```

Nothing runs until you approve it. Approval pins a SHA-256 hash of **every file** in the
extension folder plus the requested permissions; editing any file or changing the
permissions turns the extension back to `needs re-approval` and stops it. Set
`WELLS_EXTENSIONS_DIR` to use another folder.

- `wells ext approve <name> --without network` (or `files`, `process`, `state`) grants less
  than the manifest requests.
- `wells ext approve <name> --yes --expect-hash sha256:<prefix>` approves non-interactively,
  only if the content is still what `inspect` showed. Without a terminal, `--yes` is required.
- `wells ext revoke <name>` removes approval; a running app stops the extension within a second.
- `wells ext logs <name>` prints stderr and `log` messages.
- All commands except `logs` accept `--json`.

The app also lists extensions in Settings › Workspace › Extensions with Approve & run,
Revoke and Restart.

## Show the panel

Panels are registered as `ext:<extension>.<panel>` layout panels. Put one into a dock it
allows:

```bash
wells desktop run layout.toggle_panel -p panel=ext:hello.hello -p dock=right
wells desktop run extension.invoke -p extension=hello -p action=refresh
```

Right and left docks follow the Inspector / sidebar toggles; the bottom dock follows the
layout's bottom visibility.

## Manifest (`manifest.json`, version 2)

```json
{
  "manifest_version": 2,
  "name": "hello",
  "version": "1.0.0",
  "description": "optional, up to 200 characters",
  "entry": { "path": "main.sh", "args": [] },
  "panels": [
    { "id": "hello", "title": "Hello", "docks": ["right", "bottom"], "actions": ["refresh"] }
  ],
  "actions": [{ "id": "refresh", "title": "Refresh" }],
  "permissions": {
    "network": false,
    "files": { "read": ["~/notes"], "write": [] },
    "process": false,
    "state": ["sessions.read", "layout.read"]
  }
}
```

- `name` must equal the folder name: 1–32 lowercase letters, digits, `-`, `_`.
- `entry.path` is relative to the folder; a shebang interpreter must be an absolute path.
- `panels[].docks` defaults to `["right", "left"]`; `panels[].actions` defaults to all actions.
- Unknown fields are errors. Up to 8 panels and 32 actions.
- Version 1 manifests (`{"manifest_version": 1, "name", "version", "command", "args?",
  "panel": {"title"}}`) still load as a single `main` panel with no permissions.

## Permissions

| Permission | Granted | Not granted |
| --- | --- | --- |
| `network` | IP sockets (TCP/UDP, DNS) | no network; Unix sockets are **always** denied |
| `files.read` | read the listed paths (recursive) | — |
| `files.write` | read and write the listed paths | — |
| `process` | fork and run any readable binary (still sandboxed) | only the entry, its shebang interpreter and `/bin/sh` variants; no `fork` |
| `state` | receive `state` messages for the listed scopes | no Wells state |

Always available: read-only access to the extension's own (copied) code, read-write access
to a private data folder (`$WELLS_EXTENSION_DATA`, also `HOME`, `TMPDIR` and the working
directory), and system libraries. The environment is cleared except `PATH=/usr/bin:/bin`,
`HOME`, `TMPDIR`, `LANG`, `WELLS_EXTENSION`, `WELLS_EXTENSION_DATA`.

Without `process`, shell scripts may use only builtins (`printf`, `read`, `case`,
`$(( ))`): bash exits when `fork` is denied.

## Protocol

One JSON object per line. Lines longer than 64 KiB, malformed JSON, unknown types or fields,
undeclared panels and control characters are dropped and counted; more than 20 messages per
second (burst 40) are dropped; more than 500 drops in one run stops the extension.

Wells → extension:

| `type` | Fields |
| --- | --- |
| `hello` | `protocol` (1), `extension`, `granted` |
| `invoke` | `action`, `panel`, `item` |
| `state` | `scope`, `data` (only granted scopes, only when changed) |
| `ping` | `seq` — answer with any message within 15 s |
| `shutdown` | exit now; Wells kills the process group after 1 s |

Extension → Wells:

| `type` | Fields |
| --- | --- |
| `panel` | `panel`, `title?`, `message?`, `items: [{id, label, detail?, status?}]` (≤100 items; `status` is `ok`, `warn`, `error`, `busy` or `idle`) |
| `heartbeat` / `pong` | `pong` carries `seq` |
| `log` | `message`, `level?` — appended to the extension log |

`state` data: `sessions.read` is `[{id, address, name, status}]`; `layout.read` is
`{name, docks: {left|right|bottom: {visible, panels}}}`.

## Failures

Exits, hangs (no message for 15 s) and floods restart the extension after 0.5 s, 1 s, 2 s;
after three restarts it stays `failed` until you edit it, approve it again or press Restart.
The panel shows the error, `wells ext inspect` lists recent errors, and
`wells desktop diagnose` reports failed, invalid and changed extensions under `extensions`.
Each (re)start copies the folder to Wells' state directory and verifies the hash again, so a
file changed between approval and launch never runs.
