# ADR-0017: 專案空間（Spaces）與團隊（Teams）分離模型（F27、F28）

- **Status**: Accepted
- **Date**: 2026-12-14
- **Related Features**: `F27`, `F28`

> 側欄 Team 與 Space 的關係已由 [ADR-0029](./ADR-0029-space-scoped-to-folder.md) 修訂：Space 綁定資料夾，側欄只列該資料夾的 Team。
>
> Space、分頁與分割樹的保存來源已由 [ADR-0030](./ADR-0030-daemon-hosted-shared-layout.md) 改為 daemon 託管的共享文件；焦點、縮放與目前 Space 仍留在本地 `layout.json`。

## Context
目前 `wells-app` 的 `WorkspaceLayout`（ADR-0013）只有單層 `tabs: Vec<WorkspaceTab>` 與 `active_team_tab` 篩選器，缺少最上層的 **Space（專案工作區容器）**。當使用者同時處理多個 repo、或在同一資料夾開兩個不同任務（一個多 Agent 團隊＋一個獨立除錯終端）、或跨本機／遠端機器工作時，所有分頁混在一起難以管理。

## Decision
1. **Space 與 Team 正交分離（`crates/wells-app/src/layout.rs`）**：
   - 定義 `SpaceId(String)` 與 `WorkspaceSpace`:
     - `id: SpaceId`（穩定 UUID/slug，絕不以 `cwd` 當主鍵，允許同目錄建立多個獨立 Space）
     - `name: String`（可自由重新命名）
     - `machine: Option<String>`（`None` = `local`，或對應 `wells machine` alias）
     - `default_cwd: Option<String>`
     - `tabs: Vec<WorkspaceTab>`（每個 Space 獨立擁有自己的分頁列與遞迴分割樹，保證 `>= 1` tab）
     - `active_tab: usize`
     - `order: usize`（支援重新排序）
   - `WorkspaceLayout` 改以 `spaces: Vec<WorkspaceSpace>` 與 `active_space: usize` 為核心（v4 結構），並**完全向後相容遷移**既有 v1/v2/v3 `layout.json`：舊版 `tabs` 自動移入預設 `Default` Space，保留未知 `extra` 欄位且拒絕覆寫損毀 JSON。
   - **Team 不取代 Space**：跨 Team session、Standalone 終端與多個 Space 可自由共存；Space 負責「視窗工作區與分頁編組」，Team 負責「Agent 協作與 Lead/Worker 編制」。
2. **Space 操作與狀態彙整**：
   - 支援建立、切換、重新命名、排序、刪除 Space（刪除只 detach 畫面，不殺背景 daemon session）。
   - 側欄／Space 切換列彙整每個 Space 內所有 pane/session 的最高緊急狀態（`Needs You` 計數、執行中數量）。
3. **進階分頁與窗格管理（F28）**：
   - 支援分頁重新命名、拖曳或快捷鍵重排、分頁清單搜尋，以及 **Pane Zoom（單一窗格暫時滿版放大／還原）** 與調整分割比例／均衡分割（equalize splits）。

## Consequences
- **Positive**: 達成與 Herdr 一致的 `Space → Tab → Recursive Split Pane` 三層工作區架構，同時保留 `wells` 跨廠牌 Team 編排優勢。
- **Verification**:
  - Unit tests：Space CRUD／重命名／排序、同目錄多 Space 隔離、v1–v3 `layout.json` 無痛升級遷移、Pane Zoom 與 Tab 重排。
  - Integration / GPUI tests：切換 Space 不洩漏輸入給隱藏 Space 的 PTY、`TestSandbox` 多 Space 並發 session 隔離。
