# ADR-0015 Foreground identity, session membership and native UI verification

Accepted 2026-12-13. Extends ADR-0010 through ADR-0014 for F23–F26.

A shell may host an agent without changing its launch metadata. Observe only the managed local PTY foreground process group using bounded OS queries and adapter matches. Never scrape terminal text, persist process arguments or infer membership from cwd. Treat absence and ambiguity as unknown and discard stale observations on return to shell. Preserve explicit launch identity, history and resume data. Any wire additions are optional with defaults and schema coverage.

A live standalone session can be adopted by explicit stable ID without respawn. Reuse the team service, validating target, lifecycle, leader and persistence before publishing changes. Extend JSON-RPC additively only if needed, with OpenRPC and compatibility tests. No implicit moves between teams.

Use shared native workspace components and input routing. Match V3 hierarchy with real state, including empty, unknown and standalone cases. Keep the PTY primary. Exercise actual GPUI event dispatch and deterministic visual output where supported using isolated fixtures. OS tests use TestSandbox, no personal session access. Distinguish headless coverage from native display evidence. Avoid screenshot-only or source-text assertions.
