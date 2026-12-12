# F22 — Native Team workspace

- **Status**: `done`
- **Dependencies**: F16, F17, F18, F21
- **ADR**: ADR-0014

Port the V3 team-first interaction to wells-app. Keep Terminal primary, support both standalone CLI users and multi-agent teams. Reuse the existing hooks for optional native activity and preserve backward compatibility.

## Definition of Done
- [x] Folder launch supports creating or joining a Team, real CLI choice, and distinct teams sharing a folder.
- [x] Sidebar exposes Lead, Teammates, native activity and optional Wells Skill guidance without a global mode toolbar.
- [x] Team Dashboard, Workflow and Cmd+P search navigate real session data without sending keys to hidden panes.
- [x] Provider events remain opt-in, scoped and read-only in the UI. Missing data stays unknown.
- [x] Unit and sandbox integration tests, hooks and macOS packaging verified.

Native interactive smoke testing remains unverified because Computer Use access was denied. Prior hooks passed and the release package was verified; this commit and push rerun all hooks.
