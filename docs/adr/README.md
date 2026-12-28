# Architecture Decision Records (ADR)

本目錄記錄 `wells` 所有重大架構、協議、平台與測試工程決策。

## 規則
- 凡涉及 **IPC 協議變更、Crate 邊界調整、核心外部依賴選擇、macOS 系統層機制、測試策略變更**，動工前必須先新增或更新 ADR。
- 命名格式：`ADR-XXXX-short-kebab-title.md`（四位數遞增）。
- 狀態：`Proposed` | `Accepted` | `Deprecated` | `Superseded by ADR-XXXX`。
- 範本：[template.md](./template.md)

## ADR 索引

| ID | Title | Status | Date |
| :--- | :--- | :--- | :--- |
| [ADR-0001](./ADR-0001-client-server-unix-socket-jsonrpc.md) | Client-Server 分離、Unix Domain Socket 與 JSON-RPC 2.0 | Accepted | 2026-12-10 |
| [ADR-0002](./ADR-0002-pure-rust-vt100-and-portable-pty.md) | 採用純 Rust VT100 與 `portable-pty` 作為 macOS 終端引擎 | Accepted | 2026-12-10 |
| [ADR-0003](./ADR-0003-osc7501-and-out-of-band-hook-bridge.md) | 採用 OSC 7501 串流狀態協議與無 TTY Hook Bridge (`wells report`) | Accepted | 2026-12-10 |
| [ADR-0004](./ADR-0004-cost-based-testing-and-harness-gate.md) | 成本導向測試分層策略與 Harness / Git Hooks 強制門檻 | Accepted | 2026-12-10 |
| [ADR-0005](./ADR-0005-tui-dashboard-ratatui-and-macos-notifications.md) | `wells-tui` (`ratatui`) 儀表板與 macOS 原生通知實作策略 | Accepted | 2026-12-10 |
| [ADR-0006](./ADR-0006-macos-native-gpui-desktop-app.md) | 採用官方 GPUI `0.3.0` (`runtime_shaders`) 建置 macOS 原生桌面 App (`wells-app`) | Accepted | 2026-12-10 |
| [ADR-0007](./ADR-0007-macos-launchd-agent-and-log-rotation.md) | macOS `launchd` LaunchAgent 管理與 Copy-Truncate 日誌輪替 | Accepted | 2026-12-10 |
| [ADR-0008](./ADR-0008-session-persistence-and-version-handshake.md) | Session Metadata 持久化、原子寫入與 CLI/Daemon 版本握手 | Accepted | 2026-12-10 |
| [ADR-0009](./ADR-0009-remote-ssh-machine-aggregation.md) | 多機遠端 SSH Unix Socket 轉發與 Federation 路由 (`wells machine`) | Accepted | 2026-12-10 |
| [ADR-0010](./ADR-0010-agent-adapter-registry-and-session-hash.md) | Agent Adapter Registry、跨廠牌身分識別與 Session Hash 持久化 | Accepted | 2026-12-11 |
| [ADR-0011](./ADR-0011-cross-agent-teams-skills-and-needs-you.md) | Cross-Agent Team 編排、Skills CLI 與強化版 Needs You 機制 | Accepted | 2026-12-11 |
| [ADR-0012](./ADR-0012-agent-dashboard-panel-history-ui.md) | TUI 與 GPUI 的 Agent Team Dashboard、Agent Panel 與 History Revive UI | Accepted | 2026-12-11 |
| [ADR-0013](./ADR-0013-recursive-split-tree-and-native-tabs.md) | `wells-app` 遞迴二元分割樹（Recursive Split Tree）與原生分頁（Tabs） | Accepted | 2026-12-12 |
| [ADR-0014](./ADR-0014-team-workspace.md) | Team-first workspace, native activity and terminal navigation | Accepted | 2026-12-12 |
| [ADR-0015](./ADR-0015-workspace-corrections.md) | Foreground identity, team adoption and native UI verification | Accepted | 2026-12-13 |
| [ADR-0016](./ADR-0016-e2e-gui-click-shortcut-regression.md) | 端對端 GUI 實機點擊、快捷鍵與 Metal 畫面回歸測試（F62） | Accepted | 2026-12-14 |
| [ADR-0017](./ADR-0017-spaces-and-team-separation.md) | 專案空間（Spaces）與團隊（Teams）分離模型（F27、F28） | Accepted | 2026-12-14 |
| [ADR-0018](./ADR-0018-terminal-search-ime-and-text-precision.md) | 終端搜尋、中文 IME 組字、全形字格精度與媒體貼上（F31、F32） | Accepted | 2026-12-14 |
| [ADR-0019](./ADR-0019-terminal-addresses-labels-and-action-keymap.md) | 終端短位址、標籤系統與統一動作／自訂快捷鍵註冊表（F33、F35） | Accepted | 2026-12-14 |
| [ADR-0020](./ADR-0020-single-task-templates-and-first-message.md) | 單一工作範本（個人與專案）與首次訊息投遞策略（F36） | Accepted | 2026-12-14 |
| [ADR-0021](./ADR-0021-draft-protection-and-message-delivery.md) | 草稿保護與受控訊息投遞（F37） | Accepted | 2026-12-15 |
| [ADR-0022](./ADR-0022-parent-child-supervision.md) | 父子工作監督、可驗證中斷與草稿安全父工作通知（F38） | Accepted | 2026-12-15 |
| [ADR-0023](./ADR-0023-preserved-terminals-and-recovery.md) | 保留終端、故障恢復與 OSC 7577 相容策略（F39） | Accepted | 2026-12-15 |
| [ADR-0024](./ADR-0024-remote-machine-management.md) | 遠端機器管理介面：SSH 設定探索、可驗證登入、重新命名、相容性檢查與安全升級（F43） | Accepted | 2026-12-16 |
| [ADR-0025](./ADR-0025-stdio-transport-and-noninteractive-exec.md) | 受信任標準輸入輸出傳輸與非互動命令執行（F45） | Accepted | 2026-12-16 |
| [ADR-0026](./ADR-0026-cross-machine-file-workflows.md) | 跨機器檔案工作流：安全讀寫、預覽、精準替換與遠端附件暫存（F46） | Accepted | 2026-12-16 |
| [ADR-0027](./ADR-0027-macos-distribution.md) | macOS distribution and update policy | Accepted | 2026-12-17 |
| [ADR-0028](./ADR-0028-close-terminates-sessions.md) | 關閉即終止 session，移除背景預覽與收納（取代 ADR-0013 的 ⌘W detach、撤除 F29） | Accepted | 2026-12-18 |
| [ADR-0029](./ADR-0029-space-scoped-to-folder.md) | Space 綁定資料夾，側欄只列該資料夾的 Team（修訂 ADR-0017） | Accepted | 2026-12-19 |
| [ADR-0030](./ADR-0030-daemon-hosted-shared-layout.md) | Daemon 託管的共享版面、樂觀並行與三方合併（F40） | Accepted | 2026-12-19 |
| [ADR-0031](./ADR-0031-desktop-control-endpoint.md) | 桌面控制端點、`wells desktop` 自動化與遮蔽截圖（F41） | Accepted | 2026-12-19 |
| [ADR-0032](./ADR-0032-skill-workflows-and-herdr-compat.md) | Wells Skill 工作流擴充、Herdr 對照驗證與文件防漂移（F42） | Accepted | 2026-12-19 |
| [ADR-0033](./ADR-0033-remote-spaces-and-reattach.md) | 遠端 Space、機器範圍的 session 鍵與斷線不重送輸入（F44） | Accepted | 2026-12-19 |
| [ADR-0034](./ADR-0034-layout-profiles-and-dock-slots.md) | 可自訂版面：具名停駐區、內建版面副本與熱載入（F47） | Accepted | 2026-12-19 |
| [ADR-0035](./ADR-0035-sandboxed-extension-panels.md) | 擴充面板：內容雜湊批准、`sandbox-exec` 分項權限與受監督子程序（F48） | Accepted | 2026-12-19 |
| [ADR-0036](./ADR-0036-builtin-panels-and-notification-inbox.md) | 內建面板、停駐區堆疊繪製與可定位的通知收件匣（F49） | Accepted | 2026-12-19 |
| [ADR-0037](./ADR-0037-ide-jump-and-read-only-review.md) | IDE 跳轉、側欄分支追蹤與唯讀的變更審查（F56） | Accepted | 2026-12-20 |
| [ADR-0038](./ADR-0038-jira-issue-workflows.md) | Jira 工作單流程：分支連結、Keychain 權杖、確認後才寫入（F58） | Accepted | 2026-12-20 |
| [ADR-0039](./ADR-0039-git-workbench.md) | 完整 Git 工作台：整頁視圖、可取消的寫入、遠端寫入只能在 App 內確認（F66） | Accepted | 2026-12-20 |
| [ADR-0040](./ADR-0040-git-graph-view.md) | Git 視圖改為以 commit graph 為主的單一畫面、衝突處理與右鍵操作（F67） | Accepted | 2026-12-20 |
| [ADR-0041](./ADR-0041-local-updates-and-rollback.md) | 本機更新：手動／通知／自動策略、隱私開關、驗證後安裝與回退，不中斷 daemon 與 session（F50） | Accepted（預設值由 ADR-0046 修訂） | 2026-12-20 |
| [ADR-0042](./ADR-0042-reopen-closed-tabs.md) | 復原已關閉分頁：存活工作重新掛載、結束的 agent 以供應商 resume id 重啟、絕不啟動第二份（F55） | Accepted | 2026-12-20 |
| [ADR-0043](./ADR-0043-provider-session-history.md) | 供應商工作階段歷史：選擇加入的唯讀索引、去重合併、遮蔽預覽與經確認的恢復（F59） | Accepted | 2026-12-20 |
| [ADR-0044](./ADR-0044-dev-tools-panel.md) | 開發工具面板：選擇加入的唯讀叢集檢視、argv 白名單、可取消的有界執行與遮蔽輸出（F57） | Accepted | 2026-12-20 |
| [ADR-0045](./ADR-0045-herdr-import-and-rollback.md) | 從 Herdr 匯入：預設唯讀的計畫、不覆寫的套用、日誌與備份回退（F51） | Accepted | 2026-12-21 |
| [ADR-0046](./ADR-0046-official-releases-and-default-update-channel.md) | 正式發行與預設更新頻道：DMG、GitHub feed、預設通知、點擊即同意、ad hoc 手動安裝（F50，修訂 ADR-0041） | Accepted | 2026-12-21 |
| [ADR-0047](./ADR-0047-skills-workflows-and-sync.md) | 三層 Skill：Wells Skill 拆分、Workflow Skill 與 Wells 管理的自訂 Skill 同步（F68、F69、F70） | Accepted | 2026-12-21 |
| [ADR-0048](./ADR-0048-radar-panel-and-team-sidebar-layers.md) | Radar 面板（團隊與 agent 注意力總覽、藍色提示）與分層的團隊側欄（修訂 ADR-0036 的 Default 右側停駐區） | Accepted | 2026-12-21 |
| [ADR-0049](./ADR-0049-ai-usage-quota-panel.md) | AI 用量額度面板：先讀本機、使用者逐家打開才查官方用量（F72） | Accepted | 2026-12-22 |
| [ADR-0050](./ADR-0050-tool-popup-and-pinned-tool-tabs.md) | ⌘P 工具彈出視窗與釘選成分頁的工具，取代 Git 整頁與 Git Changes 面板（F73） | Accepted | 2026-12-22 |
| [ADR-0051](./ADR-0051-child-report-submission.md) | 子工作回報直達父工作：done/error 通知、文字與 Enter 分段送出並驗證、supervise 預設含 done（修訂 ADR-0021、ADR-0022） | Accepted | 2026-12-22 |
| [ADR-0052](./ADR-0052-team-revive-selection-and-session-auto-titles.md) | 團隊復原只帶回非手動結束的成員、死亡成員留在團隊視圖、Session 自動標題（F75，修訂 ADR-0011、ADR-0012） | Accepted | 2026-12-23 |
| [ADR-0053](./ADR-0053-team-membership-follows-spawn.md) | 在團隊裡開的 session 自動成為團隊成員（繼承 parent 的團隊並登記），Revive Team 帶回它們（F75） | Accepted | 2026-12-23 |
| [ADR-0054](./ADR-0054-update-relaunch-and-state-restore.md) | 更新後自動重開 App 並以還原清單完整還原、逐項驗證狀態，daemon 不重啟（F76，修訂 ADR-0041） | Accepted | 2026-12-23 |
| [ADR-0055](./ADR-0055-terminal-hyperlinks-and-cmd-hover.md) | 終端 OSC 8 超連結、跨行連結偵測與 ⌘ 懸停底線／點擊開啟（F77） | Accepted | 2026-12-23 |
| [ADR-0056](./ADR-0056-space-machine-picker-and-remote-folder-listing.md) | New Space 先選機器再瀏覽資料夾：以固定 `sh` 腳本加 stdin 路徑經 SSH 列出遠端資料夾、相容性閘門、Settings › Machines（F78，延伸 ADR-0024、ADR-0033） | Accepted | 2026-12-23 |
| [ADR-0057](./ADR-0057-remote-wells-install-over-ssh.md) | 經 SSH 在遠端 Mac 安裝／更新 Wells：固定 `sh` 腳本、執行檔走 stdin、遠端驗證 SHA-256 後原子替換到 `~/.local/bin`，只支援 macOS arm64（F79，延伸 ADR-0024、ADR-0056） | Accepted | 2026-12-23 |
| [ADR-0058](./ADR-0058-claude-session-id-from-statusline.md) | 從 statusLine 取得 Claude 對話 ID 寫入 session 紀錄、去重標記，Revive Team 對舊成員以明確的 transcript 配對補回（F81） | Accepted | 2026-12-24 |
| [ADR-0059](./ADR-0059-agent-message-envelope-and-draft-hold.md) | Agent 之間的 `<wells from reply>` 信封、可設定的草稿等待上限（預設 60 s）、長訊息轉檔與首則訊息送達追蹤（F82，延伸 ADR-0020、ADR-0021、ADR-0051） | Accepted | 2026-12-25 |
| [ADR-0060](./ADR-0060-codex-session-id-from-open-rollout.md) | 從 Codex 行程群組開著的 rollout 檔即時取得對話 ID，Revive 與單一 session 還原對舊成員以明確的 rollout 配對補回（F83，延伸 ADR-0058） | Accepted | 2026-12-25 |
| [ADR-0061](./ADR-0061-external-callers-and-hermes-skill-target.md) | 外部呼叫者（無 `WELLS_SESSION_ID`）的 CLI 契約與只寫入指名 Hermes profile 的 Skill 目標（F84，延伸 ADR-0047） | Accepted | 2026-12-27 |
| [ADR-0062](./ADR-0062-external-collaborator-mailbox-and-event-log.md) | 外部協作者身分、任務歸屬、信箱與可續傳事件紀錄（F85，延伸 ADR-0051、ADR-0059） | Accepted | 2026-12-27 |
| [ADR-0063](./ADR-0063-thin-mcp-stdio-server.md) | 薄型 Wells MCP 伺服器：`wells mcp serve` stdio、只轉呼叫 `collab.*`、唯讀與變更分離、不引入 MCP SDK（F86） | Accepted | 2026-12-27 |
| [ADR-0064](./ADR-0064-app-initiated-daemon-restart.md) | App 內一鍵重啟過期的本機 daemon：勾選要保留的 session、先優雅後強制停止、重新自動啟動打包的 daemon、以 `recovered_from_session_id` 重綁 pane，並回收自動啟動的 daemon 子行程（F88，延伸 ADR-0023） | Accepted | 2026-12-28 |
| [ADR-0065](./ADR-0065-team-binding-follows-recovery.md) | daemon 復原 session 時，團隊 lead／成員與子工作的 parent 依復原血緣改指新 session（F90，延伸 ADR-0023、ADR-0053、ADR-0064） | Accepted | 2026-12-28 |
