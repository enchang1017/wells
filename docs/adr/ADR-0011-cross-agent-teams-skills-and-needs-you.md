# ADR-0011: Cross-Agent Team 編排、Skills CLI 與強化版 Needs You 機制

- **Status**: Accepted
- **Date**: 2026-12-11
- **Related Features**: `F16`, `F17`, `F18`

## Context
在具備 `AgentKind`、`TeamRole` 與 `agent_session_hash`（ADR-0010）後，需要定義：
1. **跨廠牌 Agent Team 編排模型（F16）**：一個主控 Team Lead（例如 `agy`）如何建立團隊、同時操控 `claude` / `codex` / `grok` 等不同 Agent、跨 session 傳訊或交棒（handoff）、用 `--worktree` 避免檔案衝突、透過 Team Recipes 一鍵起隊，以及透過 `wells history` / `wells resume` / `wells team revive` 快速叫回歷史單人或整支團隊。
2. **Agent-Native Skills CLI 與多廠牌 Hooks（F17）**：如何讓本機上的 Claude Code、Codex、Antigravity、Gemini 等 Agent 安裝完即懂 `wells` 團隊協作協議，且能自動回報 `working / blocked / done` 與 `session_hash`。
3. **強化版 `Needs You` 人類介入流（F18）**：如何在既有 `AgentState::Blocked` + macOS 通知之上，支援「結構化注意原因、建議快捷選項、Quick Reply、靜默卡死偵測（Stuck Detector）」而不造成大量誤報。

## Decision
1. **Team 持久化與管理（`wells-core::team` + `wells team` CLI）**：
   - Team 定義以原子 JSON 存於 `<state_dir>/teams/<team_id>.json`（`TeamRecord`：`team_id`, `name`, `lead_session_id`, `member_session_ids`, `cwd`, `created_at_ms`, `archived_at_ms`, `notes`）。
   - Team 成員清單結合 live daemon sessions 與 `<state_dir>/sessions/` 歷史紀錄，因此即使部分 worker 已結束或重開機，仍看得出完整編制與各自的 `agent_session_hash`。
   - CLI 子命令：
     - `wells team create <name> [--lead <target>] [--cwd <dir>]`
     - `wells team ls [--all] [--json]`
     - `wells team status <team> [--json]`（輸出 Team Lead + 樹狀成員狀態、hash、worktree）
     - `wells team spawn <team> --agent <kind> [--name <name>] [--role worker|lead] [--task <desc>] [--worktree] [-- <cmd...>]`
     - `wells team msg <team> <target> <message>` / `wells team broadcast <team> <message>`（將訊息帶發送者標頭寫入目標 PTY，並記入 team mailbox 稽核紀錄 `<state_dir>/teams/<team_id>.messages.jsonl`）
     - `wells team handoff <team> --from <src> --to <dst> [--note <text>] [--lines <N>]`（讀取來源最新 VT100 畫面 + `git status --short` 摘要並注入目標 Agent）
     - `wells team promote <team> <target>`（切換 Team Lead）
     - `wells team revive <team> [--json]`（讀取全隊最後 `SessionRecord`，用各自 `agent_session_hash` 依序原地重啟 Lead 與 Workers 並保留 team 關聯）
     - `wells team up <recipe>`（讀取 `~/.config/wells/teams/<recipe>.json` 定義的團隊樣板一鍵啟動）
   - 單人歷史與重啟 CLI：
     - `wells history [--agent <kind>] [--team <team>] [--cwd <substr>] [--limit <N>] [--json]`
     - `wells resume <target> [--new-name <name>] [--cwd <dir>] [--json]`（以 `build_resume_command` 重啟並標記 `resumed_from`）
   - `--worktree` 選項：於 git repo 內自動建立 `.worktrees/wells-<team>-<name>` 與分支 `wells/<team>/<name>`（失敗時給出清楚錯誤、不汙染主工作區）。
2. **Agent-Native `wells skill` CLI 與多廠牌 Hooks（F17）**：
   - `wells-cli` 內嵌標準化 `SKILL.md`（使用 `include_str!` 確保單一二進位開箱即用），涵蓋 Team Lead 編排模式、Worker 回報規範、`needs_you` 升級規則、`handoff` 與 `revive` 工作流。
   - CLI：`wells skill print`、`wells skill install [--target agents|claude|codex|agy|all] [--dir <path>] [--dry-run]`、`wells skill status`。
   - 擴充 `wells hooks`：`AgentPreset` 新增 `Claude`, `Codex`, `Gemini`, `Opencode`, `Cursor`, `Agy`（針對有 settings JSON 的 agent 安全原子合併並備份；針對以環境變數/wrapper 運作的 agent 輸出標準設定片段與 wrapper script），且 Claude hook 自動從 stdin JSON 擷取 `session_id` 傳入 `wells report --session-hash`。
3. **強化版 `Needs You` 與靜默卡死偵測（F18）**：
   - `AgentStatus` 擴充可選欄位 `attention: Option<AttentionInfo>`（`reason`, `choices: Vec<String>`, `since_ms`, `inferred: bool`）。
   - 新增 RPC `session.quick_reply`（送出回覆文字或選項 + 自動將狀態切回 `Working` 並清除 `attention`）與 CLI `wells reply <target> <text>` / `wells attention [--json]`（依等待時間排序列出所有需要人類介入的 session，附帶 `team_name` / `agent_kind` / `role`）。
   - **靜默卡死偵測（Stuck Detector）**：`wells-core` 提供純函式偵測器 + daemon 低頻定時掃描（預設閾值可透過 `WELLS_STUCK_SECS` 調整，預設 90 秒）：僅當 session 為 `Running` 且 `AgentState::Working`、超過閾值無新 PTY 輸出、且最後幾行呈現明確互動提示特徵（如 `[y/N]`, `(yes/no)`, `Approve`, `Press Enter`, `? `）時，才將其標記為 `Blocked` 並設 `attention.inferred = true`、送出 macOS 通知，避免一般長編譯誤報。

## Consequences
- **Positive**: 任何廠牌 Coding Agent 裝完 skill 就能當 Team Lead 指揮他牌 Agent；人類隨時可透過 `wells attention` / `wells reply` 處理卡關；關機後也能靠 `wells history` 與 `wells team revive` 一鍵還原全隊。
- **Trade-offs / Risks**:
  - 靜默偵測採用保守啟發式（時間 + 畫面提示雙重條件）寧可少報不亂報，並清楚標記 `inferred = true`。
  - `--worktree` 依賴本機 `git` 指令；非 git repo 時會明確拒絕並提示。
- **Verification**:
  - Unit tests：TeamRecord/Recipe/Mailbox 原子讀寫、resume 指令生成、handoff payload 組裝、SKILL.md frontmatter 與 install target 路徑解析、多廠牌 hook merge、Stuck Detector 各種正常編譯 vs 真互動 prompt 案例。
  - Integration tests：`TestSandbox` 實測跨 session `team create -> spawn -> msg -> handoff -> stop -> team revive`、`wells history` / `wells resume`、`wells skill install --dir <tmp>`、`wells attention` + `wells reply` + 靜默卡死偵測端到端。

## Amendment（2026-12-19）：App 加入 Team 時自動接任 Lead
- Wells.app 以「加入現有 Team」啟動 session 時，若該 Team 沒有 `lead_session_id`，或記錄的 Lead 已不在 daemon 執行中 session 之列，新 session 以 `TeamRole::Lead` 啟動、不設 `parent_session_id`，並寫回 `TeamRecord.lead_session_id`；Lead 仍在執行時維持 Worker。
- 無法取得 daemon session 清單時保守維持 Worker，不搶 Lead。CLI `wells team spawn` 行為不變，仍由 `--role` 決定。
