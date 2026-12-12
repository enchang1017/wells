# ADR-0014 Team-first native workspace

- Status: Accepted
- Date: 2026-12-12
- Related feature: F22
- Revises ADR-0012 and ADR-0013 presentation. The split tree and terminal streams remain intact.

## Context
Several tasks may use the same folder and the same CLI. A terminal belongs to a managed session, while a provider's internal collaborator may have no independent PTY. The desktop needs a common way to navigate both without routing keystrokes to the wrong process.

## Decision
- Use stable team IDs and session IDs as identities. A folder suggests a destination. Let people join an existing team or create a distinct one. Prefer explicit roles and parent links. Keep legacy standalone sessions reachable and never infer team membership simply from a shared cwd.
- Use the existing spawn and team mechanisms, adapters and split tree. Launch a real command with an explicit working directory. Keep native terminal tabs as the primary surface. Place per-team Dashboard and Workflow in the sidebar, and expose global search with Cmd+P. Closing auxiliary views preserves PTYs.
- Separate provider-native activity from managed sessions. Claude hook events may publish a bounded, per-session local activity snapshot under the private Wells runtime directory. Bind records to the inherited Wells session ID, validate path inputs, and store only role, identifiers, model, state and timing. Do not persist prompts or transcripts. Only display observed data. A native child returns to its owner for interaction. No new daemon RPC or network service.
- Hook installation is opt-in. No automatic edits to user settings. Wells Skill is optional guidance for independent sessions. Missing vendor telemetry is unavailable, never estimated without a source.
- Test tree, filtering and event reduction in memory. Exercise real spawning and event delivery with TestSandbox. Verify the GPUI build and packaged application using the existing gates.
