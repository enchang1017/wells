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
| **F23** | Shell 內的前景 Agent 辨識 | Phase 6 | F22 | `done` | [F23-foreground-agent.md](./F23-foreground-agent.md) |
| **F24** | 既有 Session 建立或加入 Team | Phase 6 | F22 | `done` | [F24-adopt-session.md](./F24-adopt-session.md) |
| **F25** | V3 原生工作區視覺一致性 | Phase 6 | F22 | `done` | [F25-v3-workspace.md](./F25-v3-workspace.md) |
| **F26** | GUI 互動與視覺回歸測試 | Phase 6 | F22 | `done` | [F26-gui-regression.md](./F26-gui-regression.md) |
| **F27** | 專案空間與團隊分離 | Phase 7 | F23, F24, F25, F26 | `done` | [F27-spaces.md](./F27-spaces.md) |
| **F28** | 分頁與窗格管理 | Phase 7 | F27 | `done` | [F28-tabs.md](./F28-tabs.md) |
| **F29** | 背景工作預覽與收納 | Phase 7 | F27 | `removed` | [F29-peek.md](./F29-peek.md) |
| **F30** | 全域 Agent 導航與未讀狀態 | Phase 7 | F29 | `done` | [F30-attention.md](./F30-attention.md) |
| **F31** | 終端搜尋與文字精度 | Phase 7 | F28 | `done` | [F31-terminal.md](./F31-terminal.md) |
| **F32** | 圖片及檔案貼上 | Phase 7 | F31 | `done` | [F32-media.md](./F32-media.md) |
| **F33** | 指令面板與快捷鍵 | Phase 7 | F23, F24, F25, F26 | `done` | [F33-actions.md](./F33-actions.md) |
| **F34** | 設定與外觀 | Phase 7 | F33 | `done` | [F34-preferences.md](./F34-preferences.md) |
| **F35** | 終端位址與標籤 | Phase 8 | F23, F24, F25, F26 | `done` | [F35-addresses.md](./F35-addresses.md) |
| **F36** | 單一工作範本與首次訊息 | Phase 8 | F35 | `done` | [F36-templates.md](./F36-templates.md) |
| **F37** | 草稿保護與訊息投遞 | Phase 8 | F35 | `done` | [F37-delivery.md](./F37-delivery.md) |
| **F38** | 父子工作監督 | Phase 8 | F37 | `done` | [F38-supervision.md](./F38-supervision.md) |
| **F39** | 保留終端與故障恢復 | Phase 8 | F35 | `done` | [F39-recovery.md](./F39-recovery.md) |
| **F40** | 多視窗共享版面 | Phase 8 | F27, F39 | `done` | [F40-shared-layout.md](./F40-shared-layout.md) |
| **F41** | 桌面自動化與診斷 | Phase 8 | F33, F35 | `done` | [F41-desktop-cli.md](./F41-desktop-cli.md) |
| **F42** | Agent 操作指南與相容流程 | Phase 8 | F38, F41 | `done` | [F42-skill-workflows.md](./F42-skill-workflows.md) |
| **F43** | 遠端機器管理介面 | Phase 9 | F35 | `done` | [F43-machines.md](./F43-machines.md) |
| **F44** | 遠端空間與終端重連 | Phase 9 | F40, F43 | `done` | [F44-remote-spaces.md](./F44-remote-spaces.md) |
| **F45** | 標準輸入輸出傳輸與非互動命令 | Phase 9 | F43 | `done` | [F45-transport.md](./F45-transport.md) |
| **F46** | 跨機器檔案工作流 | Phase 9 | F45, F32 | `done` | [F46-files.md](./F46-files.md) |
| **F47** | 可自訂版面 | Phase 10 | F34, F41 | `done` | [F47-layouts.md](./F47-layouts.md) |
| **F48** | 擴充面板與權限 | Phase 10 | F47 | `done` | [F48-extensions.md](./F48-extensions.md) |
| **F49** | 內建面板與通知收件匣 | Phase 10 | F48 | `done` | [F49-panels.md](./F49-panels.md) |
| **F50** | 安裝、更新及回退 | Phase 11 | F34, F39 | `done` | [F50-distribution.md](./F50-distribution.md) |
| **F51** | Herdr 遷移與替代驗收 | Phase 11 | F30, F36, F42, F44, F46, F49, F50, F55, F57, F58, F59 | `done` | [F51-migration.md](./F51-migration.md) |
| **F52** | 快速前往與指令面板 | Phase 6 | F22 | `done` | [F52-quick-navigation.md](./F52-quick-navigation.md) |
| **F53** | 跨 Team 的 Agents 與 Needs You 面板 | Phase 6 | F22 | `done` | [F53-agents-panel.md](./F53-agents-panel.md) |
| **F54** | Herdr macOS 基本快捷鍵與分頁生命週期 | Phase 6 | F22 | `done` | [F54-mac-keymap.md](./F54-mac-keymap.md) |
| **F55** | 復原已關閉分頁與已停放工作 | Phase 11 | F28, F39, F54 | `done` | [F55-restore-tabs.md](./F55-restore-tabs.md) |
| **F56** | IDE 跳轉、變更檢視與審查流程 | Phase 11 | F41, F49 | `done` | [F56-ide-git-review.md](./F56-ide-git-review.md) |
| **F57** | 開發工具與本機環境面板 | Phase 11 | F48, F49 | `done` | [F57-dev-tools.md](./F57-dev-tools.md) |
| **F58** | 工作單與團隊開發流程 | Phase 11 | F36, F48, F56 | `done` | [F58-issue-workflows.md](./F58-issue-workflows.md) |
| **F59** | 供應商工作階段歷史與恢復 | Phase 11 | F39, F49 | `done` | [F59-provider-history.md](./F59-provider-history.md) |
| **F60** | 關閉窗格同步側欄 | Phase 6 | F54 | `done` | [F60-sidebar-close.md](./F60-sidebar-close.md) |
| **F61** | 原生設定面板 | Phase 6 | F54 | `done` | [F61-settings.md](./F61-settings.md) |
| **F62** | 全介面 GUI 互動點擊、快捷鍵與原生 Metal 畫面回歸測試 | Phase 6 | F26, F60, F61 | `done` | [F62-gui-e2e-click-shortcut-regression.md](./F62-gui-e2e-click-shortcut-regression.md) |
| **F63** | Midnight 靜態首頁 | Design | F25 | `done` | [F63-home.md](./F63-home.md) |
| **F64** | Black Gold 黑金主題 | Design | F34, F61 | `done` | [F64-black-gold.md](./F64-black-gold.md) |
| **F65** | Black Gold 墨黑底色 | Design | F64 | `done` | [F65-ink-black.md](./F65-ink-black.md) |
| **F66** | 完整 Git 工作台 | Phase 11 | F56 | `done` | [F66-git-workbench.md](./F66-git-workbench.md) |
| **F67** | Git graph 單一畫面視圖 | Phase 11 | F66 | `done` | [F67-git-graph-view.md](./F67-git-graph-view.md) |
| **F68** | 自訂 Skill 管理與同步 | Phase 12 | F17, F42, F61 | `done` | [F68-custom-skills.md](./F68-custom-skills.md) |
| **F69** | Workflow Skill：內建多 Agent 工作流 | Phase 12 | F16, F36, F58, F66, F68 | `done` | [F69-workflow-skills.md](./F69-workflow-skills.md) |
| **F70** | Wells Skill 拆分、評估、一鍵安裝與升級提示 | Phase 12 | F42, F50, F68, F69, v2 設計 | `done` | [F70-wells-skill-split.md](./F70-wells-skill-split.md) |
| **F71** | Settings 重新設計：固定尺寸與左側導覽 | Design | F34, F47, F61 | `done` | [F71-settings-redesign.md](./F71-settings-redesign.md) |
| **F72** | AI 用量額度面板（5 小時／7 天剩餘量） | Phase 12 | F71 | `done` | [F72-ai-usage-quota-panel.md](./F72-ai-usage-quota-panel.md) |
| **F73** | ⌘P 工具彈出視窗與釘選成分頁 | Phase 12 | F49, F52, F57, F58, F59, F67 | `done` | [F73-tool-popup-pin.md](./F73-tool-popup-pin.md) |
| **F74** | 子工作回報直達父工作：done 通知與分段送出 | Phase 12 | F37, F38, F68 | `done` | [F74-child-report-delivery.md](./F74-child-report-delivery.md) |
| **F75** | 團隊復原修正、死亡成員顯示與 History 自動命名 | Phase 12 | F16, F20, F22, F39, F59 | `done` | [F75-team-revive-and-history-names.md](./F75-team-revive-and-history-names.md) |
| **F76** | 更新後自動重開並完整還原狀態 | Phase 12 | F50, F73 | `done` | [F76-update-relaunch.md](./F76-update-relaunch.md) |
| **F77** | 終端連結：⌘ 懸停與點擊開啟 | Phase 12 | F31, F35 | `done` | [F77-terminal-links.md](./F77-terminal-links.md) |
| **F78** | New Space 機器選擇、遠端資料夾瀏覽與機器管理 | Phase 12 | F43, F44 | `done` | [F78-space-machine-picker.md](./F78-space-machine-picker.md) |
| **F79** | 從 App 一鍵在遠端 Mac 安裝／更新 Wells | Phase 12 | F43, F76, F78 | `done` | [F79-remote-install.md](./F79-remote-install.md) |
| **F80** | 側邊欄用量精簡表格與顯示開關 | Phase 12 | F72 | `done` | [F80-usage-table.md](./F80-usage-table.md) |
| **F81** | Revive 接續原本的 Claude 對話 | Phase 12 | F75 | `done` | [F81-claude-resume-id.md](./F81-claude-resume-id.md) |
| **F82** | Agent 訊息信封、草稿等待、長訊息轉檔與首則訊息追蹤 | Phase 12 | F37, F74 | `done` | [F82-agent-messaging.md](./F82-agent-messaging.md) |
| **F83** | Revive 接續原本的 Codex 對話 | Phase 12 | F81 | `done` | [F83-codex-resume-id.md](./F83-codex-resume-id.md) |
| **F84** | Wells × Hermes：外部呼叫者 CLI 流程與指名 profile 的 Skill 安裝／同步 | Phase 13 (External) | F68, F70, F82 | `done` | [F84-hermes-cli-skill.md](./F84-hermes-cli-skill.md) |
| **F85** | 外部協作者信箱與事件橋接（附 Hermes adapter） | Phase 13 (External) | F38, F74, F82, F84 | `done` | [F85-external-collaborator-mailbox.md](./F85-external-collaborator-mailbox.md) |
| **F86** | 薄型 Wells MCP 整合 | Phase 13 (External) | F84, F85 | `done` | [F86-thin-mcp.md](./F86-thin-mcp.md) |
| **F88** | 版本不符警告上的一鍵「Restart daemon」與 session 保留 | Phase 12 | F39, F50 | `done` | [F88-daemon-restart-button.md](./F88-daemon-restart-button.md) |
| **F89** | 遠端分頁關閉與失效 session 綁定修正 | Phase 12 | F44, F60 | `in_progress` | [F89-remote-tab-close.md](./F89-remote-tab-close.md) |
| **F90** | 復原 Team Lead 後團隊綁定與父子關係跟隨新 session | Phase 12 | F39, F75, F88 | `in_progress` | [F90-lead-recovery-binding.md](./F90-lead-recovery-binding.md) |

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
    F22 --> F23
    F22 --> F24
    F22 --> F25
    F22 --> F26
    F23 --> F27
    F24 --> F27
    F25 --> F27
    F26 --> F27
    F27 --> F28
    F27 --> F29
    F29 --> F30
    F28 --> F31
    F31 --> F32
    F23 --> F33
    F24 --> F33
    F25 --> F33
    F26 --> F33
    F33 --> F34
    F23 --> F35
    F24 --> F35
    F25 --> F35
    F26 --> F35
    F35 --> F36
    F35 --> F37
    F37 --> F38
    F35 --> F39
    F27 --> F40
    F39 --> F40
    F33 --> F41
    F35 --> F41
    F38 --> F42
    F41 --> F42
    F35 --> F43
    F40 --> F44
    F43 --> F44
    F43 --> F45
    F45 --> F46
    F32 --> F46
    F34 --> F47
    F41 --> F47
    F47 --> F48
    F48 --> F49
    F34 --> F50
    F39 --> F50
    F30 --> F51
    F36 --> F51
    F42 --> F51
    F44 --> F51
    F46 --> F51
    F49 --> F51
    F50 --> F51
    F55 --> F51
    F57 --> F51
    F58 --> F51
    F59 --> F51
    F22 --> F52
    F22 --> F53
    F22 --> F54
    F54 --> F60
    F54 --> F61
    F26 --> F62
    F60 --> F62
    F61 --> F62
    F28 --> F55
    F39 --> F55
    F54 --> F55
    F41 --> F56
    F49 --> F56
    F48 --> F57
    F49 --> F57
    F36 --> F58
    F48 --> F58
    F56 --> F58
    F56 --> F66
    F66 --> F67
    F67 --> F73
    F38 --> F74
    F68 --> F74
    F16 --> F75
    F20 --> F75
    F22 --> F75
    F39 --> F75
    F59 --> F75
    F50 --> F76
    F73 --> F76
    F31 --> F77
    F35 --> F77
    F43 --> F78
    F44 --> F78
    F43 --> F79
    F76 --> F79
    F78 --> F79
    F72 --> F80
    F75 --> F81
    F37 --> F82
    F74 --> F82
    F81 --> F83
    F68 --> F84
    F70 --> F84
    F82 --> F84
    F38 --> F85
    F74 --> F85
    F82 --> F85
    F84 --> F85
    F84 --> F86
    F85 --> F86
    F39 --> F88
    F50 --> F88
    F44 --> F89
    F60 --> F89
    F39 --> F90
    F75 --> F90
    F88 --> F90
    F39 --> F59
    F49 --> F59
    F17 --> F68
    F42 --> F68
    F61 --> F68
    F68 --> F69
    F16 --> F69
    F36 --> F69
    F58 --> F69
    F66 --> F69
    F68 --> F70
    F69 --> F70
    F50 --> F70
```

## Herdr 替代範圍與順序

以 macOS 日常操作為範圍。比對本機 hc 0.1.23、herdr-app 0.1.21 的指令清單，以及 [Herdr Desktop](https://github.com/herdrdev/herdr-app/blob/master/README.md)、[Core](https://github.com/herdrdev/herdr-core/blob/master/README.md) 和 [桌面指令](https://github.com/herdrdev/herdr-app/blob/master/docs/commands.md)。這是規劃，不表示已達成相容。其他桌面作業系統、第三方手機客戶端及直接執行 Herdr 外掛不在這次 macOS 驗收範圍。

F52–F54 是依使用回饋追加的優先修復，與 F23–F26 並行。先完成這批修復。後續按照依賴圖領取，優先順序如下。

- F27–F34 讓日常工作可以在 Wells 內完成。沿用 F21 的分割樹與 F22 的團隊，不用 Team 代替 Space。
- F35–F42 在 F03–F07、F11、F15–F18 之上補足終端控制、恢復及 Agent 工作流。
- F43–F46 擴充 F14，從遠端清單走到實際操作與檔案傳輸。
- F47–F49 先確立版面和擴充權限，再交付可替換的面板。
- F50–F51 驗證發行、遷移及回退。以 GUI、CLI、遠端與自動化工作流逐項比對，記錄不支援情況及重現步驟。

F55–F59 補上本機 Herdr 設定使用的復原分頁、開發工具、工作單及歷史流程。這些是可選功能。F51 是最終驗收，功能編號不等於開工順序。

## Skill 三層（F68–F70）

依 [ADR-0047](../docs/adr/ADR-0047-skills-workflows-and-sync.md) 規劃：Wells Skill（內建）、Workflow Skill（內建多 agent 工作流）、Custom Skill（使用者自己的，由 Wells 同步到各 agent 的 skills 目錄）。F68 原本排在 ⌘P 工具彈出視窗／釘選之後；該工作已由 F73 完成，F68 依依賴圖即可開工。順序為 ADR-0047 → F68 → F69 → F70：F68 建立目錄、同步帳本、信任與 Settings › Skills，F69 的 workflow 是放在同一套目錄裡的 skill，F70 的拆分與升級提示需要 F68 的多檔同步與版本狀態，並把 F69 的 workflow 寫進參考檔。

## 外部協作者與 Hermes（F84–F86）

依 [ADR-0061](../docs/adr/ADR-0061-external-callers-and-hermes-skill-target.md)、[ADR-0062](../docs/adr/ADR-0062-external-collaborator-mailbox-and-event-log.md)、[ADR-0063](../docs/adr/ADR-0063-thin-mcp-stdio-server.md) 規劃，讓不在 Wells PTY 裡的 agent（第一個對象是 Hermes）使用 Wells。順序為 F84 → F85 → F86，不並行：

- F84 先建立外部呼叫者契約（`wells discover`、`references/external-callers.md`）與只寫入指名 profile 的 Hermes skill 目標。
- F85 在 daemon 加入協作者身分、任務歸屬、信箱與可續傳事件；它的 Hermes adapter 指引寫進 F84 建立的 `references/hermes.md`，而且兩者都改 `wells-cli` 的指令表與內建 skill，並行會產生合併衝突，也違反共用 target 目錄一次只跑一個編譯 agent 的紀律。F85 的 daemon 核心本身不需要 F84 的程式碼。
- F86 的 MCP 工具只轉呼叫 F84 的 `discover` 組裝函式與 F85 的 `collab.*`，必須最後做。

三者在真實 Hermes 端到端手動驗收完成前，都必須明示「未經真實 Hermes 驗收」。Hermes 的收件／喚醒（webhook、api_server）尚未驗證，第一版只提供檔案與 NDJSON 消費者。

