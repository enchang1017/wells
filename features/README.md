# `wells` Feature Backlog & Item Board

> **規則（Rule of Engagement）**
> 1. **`F00-test-harness` 是所有開發的前置 Gate**：必須先把測試 harness 建置完成並通過自測，才能開始實作 `F01+`。
> 2. **領取 Item 流程**：挑一個所有前置依賴皆為 `done` 的 item，將狀態改為 `in_progress`，照規格實作並補齊對應測試，最後跑完 `./scripts/verify.sh` 全數通過後才標記為 `done`。
> 3. **每個 Item 都必須附帶完整測試**（Unit + Integration + Edge Cases），不可跳過。

---

## Feature Board

| ID | Feature | Phase | Dependencies | Status | Spec |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **F00** | Testing & Verification Harness (Gatekeeper) | Gate | None | `done` | [F00-test-harness.md](./F00-test-harness.md) |
| **F01** | JSON-RPC 2.0 Protocol & OpenRPC Schema | Phase 1 (MVP) | F00 | `done` | [F01-protocol-and-schema.md](./F01-protocol-and-schema.md) |
| **F02** | macOS Background Daemon & Unix Socket Server | Phase 1 (MVP) | F00, F01 | `done` | [F02-daemon-and-ipc.md](./F02-daemon-and-ipc.md) |
| **F03** | macOS PTY & Session Lifecycle Manager | Phase 1 (MVP) | F02 | `done` | [F03-pty-session-manager.md](./F03-pty-session-manager.md) |
| **F04** | Pure-Rust VT100 Screen Engine, Read & Send | Phase 1 (MVP) | F03 | `done` | [F04-vt-screen-and-read.md](./F04-vt-screen-and-read.md) |
| **F05** | OSC 7501 Program Status Protocol & Hook Bridge | Phase 1 (MVP) | F04 | `done` | [F05-osc7501-and-hooks.md](./F05-osc7501-and-hooks.md) |
| **F06** | Real-Time Event Bus & Blocking Wait Primitives | Phase 1 (MVP) | F05 | `done` | [F06-event-bus-and-wait.md](./F06-event-bus-and-wait.md) |
| **F07** | Interactive Raw-Mode Attach & Resize Sync | Phase 1 (MVP) | F04, F06 | `done` | [F07-interactive-attach.md](./F07-interactive-attach.md) |
| **F08** | macOS Native Attention Notifications | Phase 2 (macOS) | F06 | `done` | [F08-macos-notifications.md](./F08-macos-notifications.md) |
| **F09** | macOS `launchd` Integration & Log Rotation | Phase 2 (macOS) | F02 | `done` | [F09-macos-launchd.md](./F09-macos-launchd.md) |
| **F10** | Coding Agent Presets & Hook Installer | Phase 2 (macOS) | F05, F06 | `done` | [F10-agent-presets-and-hooks.md](./F10-agent-presets-and-hooks.md) |
| **F11** | Session Metadata Persistence & Safe Upgrade | Phase 2 (macOS) | F03, F06 | `done` | [F11-session-persistence-and-upgrade.md](./F11-session-persistence-and-upgrade.md) |
| **F12** | Terminal UI Dashboard (`wells-tui`) | Phase 3 (UI/Remote) | F06, F07 | `done` | [F12-tui-dashboard.md](./F12-tui-dashboard.md) |
| **F13** | Native macOS Desktop Client (`wells-app` / GPUI) | Phase 3 (UI/Remote) | F06, F07 | `done` | [F13-macos-gui-app.md](./F13-macos-gui-app.md) |
| **F14** | Multi-Machine SSH Aggregation (`wells machine`) | Phase 3 (UI/Remote) | F02, F06 | `done` | [F14-remote-ssh-machines.md](./F14-remote-ssh-machines.md) |
| **F15** | Agent Adapter Registry, Identity & Session Hash Persistence | Phase 4 (Agent-Native) | F11 | `done` | [F15-agent-adapters-and-session-hash.md](./F15-agent-adapters-and-session-hash.md) |
| **F16** | Cross-Agent Team Engine, History & Fast Revive | Phase 4 (Agent-Native) | F15 | `done` | [F16-cross-agent-teams-and-revive.md](./F16-cross-agent-teams-and-revive.md) |
| **F17** | Agent-Native `wells skill` CLI & Multi-Agent Hooks | Phase 4 (Agent-Native) | F15, F16 | `done` | [F17-skills-cli-and-multi-agent-hooks.md](./F17-skills-cli-and-multi-agent-hooks.md) |
| **F18** | Enhanced `Needs You` Queue, Quick Reply & Stuck Detection | Phase 4 (Agent-Native) | F15, F16 | `done` | [F18-needs-you-and-stuck-detection.md](./F18-needs-you-and-stuck-detection.md) |
| **F19** | `wells-tui` Upgrade: Team Tree Dashboard, Agent Panel & History | Phase 4 (Agent-Native) | F16, F18 | `done` | [F19-tui-team-dashboard-and-panel.md](./F19-tui-team-dashboard-and-panel.md) |
| **F20** | `wells-app` (GPUI) Upgrade: Agent Icons, Team Tabs/Grid & History | Phase 4 (Agent-Native) | F16, F18 | `done` | [F20-gpui-agent-dashboard-and-history.md](./F20-gpui-agent-dashboard-and-history.md) |
| **F21** | `wells-app` True Recursive Split Tree & Native Terminal Tabs | Phase 4 (Agent-Native) | F20 | `done` | [F21-recursive-split-tree-and-tabs.md](./F21-recursive-split-tree-and-tabs.md) |
| **F22** | Native Team workspace | Phase 5 | F16, F17, F18, F21 | `done` | [F22-team-workspace.md](./F22-team-workspace.md) |

---

## Dependency Graph

```mermaid
flowchart LR
    F00[F00 Test Harness] --> F01[F01 Protocol & Schema]
    F01 --> F02[F02 Daemon & Unix Socket]
    F02 --> F03[F03 PTY & Sessions]
    F03 --> F04[F04 VT100 Read & Send]
    F04 --> F05[F05 OSC 7501 & Hooks]
    F05 --> F06[F06 Event Bus & Wait]
    F04 --> F07[F07 Interactive Attach]
    F06 --> F07

    F06 --> F08[F08 macOS Notifications]
    F02 --> F09[F09 macOS launchd]
    F05 --> F10[F10 Agent Hook Presets]
    F06 --> F10
    F03 --> F11[F11 Persistence & Upgrade]
    F06 --> F11

    F06 --> F12[F12 TUI Dashboard]
    F07 --> F12
    F06 --> F13[F13 macOS GPUI App]
    F07 --> F13
    F02 --> F14[F14 Remote SSH Machines]
    F06 --> F14

    F11 --> F15[F15 Agent Adapters & Hash]
    F15 --> F16[F16 Cross-Agent Teams & Revive]
    F15 --> F17[F17 Skills CLI & Multi Hooks]
    F16 --> F17
    F15 --> F18[F18 Needs You & Stuck Detect]
    F16 --> F18
    F16 --> F19[F19 TUI Team Dashboard]
    F18 --> F19
    F16 --> F20[F20 GPUI Agent Dashboard]
    F18 --> F20
    F20 --> F21[Recursive splits and tabs]
    F21 --> F22[Native Team workspace]
    F17 --> F22
```
