# ADR-0019: 終端短位址、標籤系統與統一動作／自訂快捷鍵註冊表（F33、F35）

- **Status**: Accepted
- **Date**: 2026-12-14
- **Related Features**: `F33`, `F35`

## Context
1. **終端位址與標籤（F35）**：目前 session 僅有 8 碼 hex ID 與可選 `name`。跨 Agent 編排與多機操作時，使用者與上層 Agent 需要像 `hc` 一樣精簡的短位址（如 `t1`, `t2`）、機器限定位址（如 `remote:t1` / `local:worker`）以及任意 `key=value` 標籤（增刪與依標籤篩選查詢），同時嚴格禁止自動重用已終止目標或在目標歧義時靜默送出指令。
2. **統一指令面板與自訂快捷鍵（F33）**：目前快捷鍵散落在 `keymap.rs` 與 `ui.rs`，無法讓使用者自訂鍵位、偵測衝突、還原預設或在設定檔損毀時安全回退。

## Decision
1. **短位址與標籤（`wells-protocol`, `wells-core`, `wells-cli` — F35）**：
   - `SessionInfo` 與 `SessionRecord` 增補向後相容欄位：`#[serde(default, skip_serializing_if = "Option::is_none")] pub address: Option<String>`（單調遞增 `t1`, `t2`, ...，絕不重用已終止 session 的短位址）與 `#[serde(default, skip_serializing_if = "BTreeMap::is_empty")] pub labels: BTreeMap<String, String>`。
   - `SessionSpawnParams` 增補 `labels: BTreeMap<String, String>`；新增 `session.label` RPC（`set` / `remove` 標籤並同步 OpenRPC schema）與 `wells label <target> set k=v / rm k`、`wells ls --label k=v`。
   - 目標解析器統一支援：機器前綴（`machine:target`）、精確短位址（`t1`）、精確名稱、精確 ID、唯一前綴；**對非查詢類寫入操作（`send` / `reply` / `attach` / `kill`）絕不自動匹配已結束 session**，遇到歧義必回明確錯誤（含候選清單），CLI `--json` 與 GUI 共用同一套解析規則。
2. **統一動作註冊表與自訂鍵位（`crates/wells-app/src/keymap.rs` — F33）**：
   - 建立集中式 `ActionRegistry`（列舉所有動作 ID、情境 context、參數說明、預設鍵位與簡短描述），Command Palette 與設定面板皆由此單一來源產生。
   - 支援於 `~/.config/wells/keymap.json`（或設定檔）覆寫鍵位，提供純函式衝突偵測器（同一 context 下重複綁定即回報衝突清單）、一鍵還原預設，以及檔案格式錯誤時安全回退預設值並保留原檔不覆寫。

## Consequences
- **Positive**: `wells` CLI 獲得與 `hc` 同等級的精簡地址與標籤編排能力；`wells-app` 的快捷鍵與指令面板進入完全資料驅動時代。
- **Verification**:
  - Unit tests：短位址單調遞增不重用、機器前綴與歧義拒絕、標籤驗證與過濾、ActionRegistry 完整性、鍵位衝突偵測與損毀設定回退。
  - Integration tests：`TestSandbox` 驗證 `wells run --label`、`wells label`、`wells ls --label`、`t1` 短位址操作及歧義拒絕。
