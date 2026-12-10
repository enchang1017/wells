# ADR-0003: 採用 OSC 7501 串流狀態協議與無 TTY Hook Bridge (`wells report`)

- **Status**: Accepted
- **Date**: 2026-12-10
- **Related Features**: `F05`, `F06`, `F08`, `F10`

## Context
傳統終端多工器（如 `tmux`）不知道裡面的 Coding Agent 正在思考、卡住等授權還是已完成，若靠螢幕截字（screen scraping）既脆弱又耗資源。另一方面，像 Claude Code 這類工具的外部 Hook 子進程常在沒有 controlling TTY（`/dev/tty` 不可用）的環境執行，無法直接將 OSC 序列寫回終端流。

## Options Considered
1. **畫面關鍵字啟發式偵測（Screen Scraping）**：
   - 優點：無須 Agent 配合。
   - 缺點：極度脆弱，Agent UI 改版或輸出日誌含關鍵字就會誤報。
2. **純 OSC 7501（Program Status Protocol）**：
   - 優點：開放標準、來源端精準回報。
   - 缺點：無 TTY 的背景 Hook 無法寫入 OSC 序列。
3. **OSC 7501 串流解析 + Out-of-Band `wells report`（雙通道統一狀態機）**：
   - 優點：支援原生存取 OSC 7501 的 Agent（含 `7501;?` 能力探測回應），同時讓無 TTY 的 Hook 透過 `$WELLS_SESSION_ID` 直接走 Unix socket 回報狀態，兩者收斂到同一個 `AgentStatus` 與 `EventBus`。

## Decision
採用 **雙通道統一狀態模型**：
1. 在 PTY 輸出管線內實作 **chunk-safe OSC 7501 串流掃描器**（同時支援 `ST` `\x1b\\` 與 `BEL` `\x07`，正規化 `needs_you` -> `blocked`，並回應 `7501;?` 能力探測）。
2. Daemon 啟動子進程時自動注入 `WELLS_SESSION_ID`、`WELLS_SESSION_NAME`、`WELLS_SOCKET`。
3. 提供 `wells report --state ...` 指令，讓無 TTY Hook 直接更新同一個 session 狀態並觸發相同事件。

## Consequences
- **Positive**: 零輪詢、精準狀態追蹤，同時涵蓋原生 OSC 7501 與 Hook-based Coding Agents。
- **Trade-offs / Risks**: 串流掃描器必須嚴格防護跨 chunk 切割、UTF-8 多位元組與未關閉惡意長序列（強制 4 KB payload 上限）。
- **Verification**:
  - Unit tests（低成本高覆蓋）：1-byte 逐字元切割、UTF-8 混排、非 7501 OSC/CSI 透傳、未閉合超長序列防護。
  - Integration tests（真實邊界）：Mock OSC 7501 Agent、`7501;?` 探測回應、無 TTY detached hook 呼叫 `wells report`。
