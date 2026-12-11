# ADR-0010: Agent Adapter Registry、跨廠牌身分識別與 Session Hash 持久化

- **Status**: Accepted
- **Date**: 2026-12-11
- **Related Features**: `F15`

## Context
目前 `wells` 的 `SessionInfo` 與 `SessionRecord`（ADR-0008）只保存通用 PTY metadata（`id`, `name`, `command`, `cwd`, `process`, `status`），無法表達：
1. 這個 session 跑的是哪一家 Coding Agent（`agy`, `claude`, `codex`, `grok`, `gemini`, `cursor`, `opencode`, `shell`, `custom`），以及該用哪個圖示與品牌色。
2. 這個 session 是否屬於某個跨廠牌 Agent Team，以及它是 `lead`（Team Lead）還是 `worker`、由哪個 `parent_session_id` 建立。
3. 各家 Coding Agent 自己內部的對話/Thread ID（**`agent_session_hash`**），導致重開或 daemon 重啟後只能重跑裸指令，無法用原生 `--resume <hash>` 接續原本對話記憶。

限制：
- 必須與既有 `SessionInfo`、`SessionRecord`（schema v1）與 OpenRPC 1.3.2 契約完全向後相容：所有新增欄位一律使用 `#[serde(default, skip_serializing_if = "Option::is_none")]`（或適當 default），舊檔案與舊 client 不中斷。
- 不新增重型外部依賴（維持 `serde` / `serde_json` / 既有 workspace crates）。

## Decision
1. **標準化領域型別（`wells-protocol::types`）**：
   - `AgentKind` enum：`Agy`, `Claude`, `Codex`, `Grok`, `Gemini`, `Cursor`, `Opencode`, `Shell`, `Custom(String)`（序列化為小寫字串如 `"agy"`, `"claude"`, `"codex"`, `"grok"`, `"gemini"`, `"cursor"`, `"opencode"`, `"shell"`，未知字串保留為 `Custom`）。
   - `TeamRole` enum：`Solo`（預設）、`Lead`、`Worker`。
   - `SessionMeta`（嵌入 `SessionInfo` 與 `SessionRecord`，均採 `#[serde(default)]`）：
     - `agent_kind: Option<AgentKind>`
     - `team_id: Option<String>`
     - `team_name: Option<String>`
     - `role: TeamRole`（default `Solo`）
     - `parent_session_id: Option<SessionId>`
     - `agent_session_hash: Option<String>`（該 vendor agent 的原生對話/會話 ID）
     - `task_summary: Option<String>`（目前任務簡介）
     - `worktree_path: Option<String>`（若為 worktree 隔離 session）
   - `SessionSpawnParams` 新增可選欄位：`agent_kind`, `team_id`, `team_name`, `role`, `parent_session_id`, `agent_session_hash`, `task_summary`, `worktree_path`。
   - `SessionReportParams` 新增可選欄位：`session_hash: Option<String>`、`task_summary: Option<String>`，讓 hook 與 OSC 7501 都能即時更新 `agent_session_hash`。
   - 新增輕量 RPC 方法 `session.update_meta`（更新 `agent_session_hash`, `task_summary`, `role`, `team_id`, `team_name`, `agent_kind`），並同步註冊到 OpenRPC schema；新增 `DaemonEvent::SessionMetaUpdated`。
2. **OSC 7501 擴充鍵值（向後相容）**：
   - `wells-core::osc7501` 允許額外可選 key：`session_hash=<id>`（別名 `sid=`）與 `task=<summary>`，不影響既有 parser 行為；舊格式完全相容。
3. **Agent Adapter Registry（`wells-core::adapters`）**：
   - 內建 `AgentAdapter` 註冊表，涵蓋 `agy`、`claude`、`codex`、`grok`、`gemini`、`cursor`、`opencode`、`shell`：
     - `kind`, `display_name`, `cli_binary`, `icon_glyph`（TUI 用 Unicode/Nerd 徽章）, `icon_key`（GPUI 用圖示鍵）, `accent_hex`（品牌色）。
     - `detect_from_command(cmd: &[String]) -> AgentKind`：從指令 basename 自動推斷（例如 `claude`, `codex`, `agy`, `grok`, `gemini`, `cursor-agent`, `opencode`, `zsh/bash/fish`）。
     - `build_resume_command(record: &SessionRecord) -> Vec<String>`：
       - 若有 `agent_session_hash`，依各廠牌規則組出原生 resume 指令：
         - `agy`: `["agy", "--resume", hash]`
         - `claude`: `["claude", "--resume", hash]`
         - `codex`: `["codex", "resume", hash]`
         - `grok`: `["grok", "--resume", hash]`
         - `gemini`: `["gemini", "--resume", hash]`
         - `cursor`: `["cursor-agent", "--resume", hash]`
         - `opencode`: `["opencode", "--session", hash]`
       - 若使用者在 `~/.config/wells/agents.json` 覆寫自訂 adapter 規則（`resume_args` 模板含 `{hash}`），優先採用使用者覆寫。
       - 若無 `agent_session_hash` 或為 `shell`/`custom`，回退重跑原 `record.command`。
     - `extract_session_hash_from_line(kind, line) -> Option<String>`：純函式，從 PTY 輸出偵測常見的原生 session/conversation ID（例如 `Session ID: <id>`, `Conversation ID: <id>`, `codex resume <id>`, `claude --resume <id>`），自動綁定到該 session 並持久化。
4. **環境變數傳遞**：
   - PTY spawn 時除了 `WELLS_SESSION_ID` / `WELLS_SOCKET`，亦注入 `WELLS_TEAM_ID`（若有）、`WELLS_TEAM_ROLE`、`WELLS_PARENT_SESSION_ID`（若有）、`WELLS_AGENT_KIND`，方便子 Agent 與 detached hooks 自動得知自己的團隊身分。
   - 若 `WELLS_SESSION_ID` 已存在於呼叫 `wells run` 的父環境且未顯式指定 `--parent`，CLI 可自動帶入 `parent_session_id`（可由 `--no-parent` 關閉），天然形成 `Lead -> Worker` 父子鏈。
5. **SessionRecord 持久化升級**：
   - `SessionRecord` 維持 `schema_version = 2`（讀取端相容 `schema_version = 1` 與 `2`），將 `meta: SessionMeta` 與 `last_resume_command` 原子寫入 `<state_dir>/sessions/<id>.json`，確保 daemon 停止或機器重開後仍可秒速查回所有人的 session hash。

## Consequences
- **Positive**: 所有後續功能（Cross-Agent Team、Skills、Needs You、TUI/GPUI Dashboard 與 History Revive）共用同一套強型別身分與 Session Hash 契約，且 100% 相容既有測試與舊 state 檔。
- **Trade-offs / Risks**: 不同 CLI Agent 版本可能變更 resume flag，透過 `~/.config/wells/agents.json` 覆寫與 `wells session bind-hash` 提供逃生口。
- **Verification**:
  - Unit tests：AgentKind/TeamRole serde 往返、v1/v2 `SessionRecord` 向後相容讀取、8 種內建 adapter 的偵測/resume 指令組裝/自訂覆寫、stdout session hash 擷取邊界案例、OSC 7501 `session_hash=` 解析。
  - Integration tests：spawn 自動帶入 `agent_kind` + `parent_session_id`、透過 `wells report --session-hash` 與 `wells session bind-hash` 寫入並持久化，daemon 重啟後仍可從 state dir 讀回 `agent_session_hash` 與正確 `resume` 指令。
