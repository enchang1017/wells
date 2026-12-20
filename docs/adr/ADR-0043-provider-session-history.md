# ADR-0043: 供應商工作階段歷史：選擇加入的唯讀索引、去重合併、遮蔽預覽與經確認的恢復（F59）

- **Status**: Accepted
- **Date**: 2026-12-20
- **Related Features**: `F59`（延伸 ADR-0012、ADR-0023、ADR-0036、ADR-0042）

## Context

History（`⌘Y`，ADR-0012）只列出 Wells 自己的 session 記錄。使用者在 Wells 之外用 Claude Code 或 Codex 開過的對話，只存在供應商自己的目錄裡：

- Claude Code：`~/.claude/projects/<編碼後的 cwd>/<session-id>.jsonl`，每行是一個事件（`type` 為 `user`、`assistant`、`summary` 等），帶 `sessionId`、`cwd`、`timestamp`，assistant 訊息帶 `model`。
- Codex：`~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl`。新版每行包成 `{type, payload}`（`session_meta`、`response_item`、`turn_context`、`event_msg`）；舊版第一行是 `{id, timestamp}`，之後是裸的 `{type:"message", role, content}`；更早的版本是單一 JSON 檔 `{session, items}`。

這些目錄含有完整的對話內容，可能有金鑰與私人資料。F59 要把它們併進 `⌘Y`，同時：

- 不能在使用者同意之前讀取任何供應商目錄，也不能寫入、移動或刪除其中任何檔案。
- 同一段對話可能同時出現在 Wells 記錄（`agent_session_hash`）和供應商目錄，要合併成一列。
- 供應商格式會隨版本變動，解析失敗不能讓整個面板失效。
- 恢復必須沿用 F55 的 `restore_spawn`：不啟動第二份、CLI 不在 PATH 或資料夾不存在時說明原因。

## Options Considered

1. **每次開啟 `⌘Y` 都直接掃描供應商目錄**：不需要額外的檔案，但沒有選擇加入的步驟，也會在使用者沒預期時讀取私人資料。
2. **把對話內容複製進 Wells 的狀態目錄**：預覽快，但等於複製一份私人資料，「忘記」時也很難保證清乾淨。
3. **選擇加入後只存輕量索引，預覽時才唯讀地讀取原檔的開頭（採用）**。

## Decision

- **選擇加入**：每個來源（`claude`、`codex`）預設關閉。使用者在 History 的 All 分頁首次提示、Settings › Workspace 的「History import」開關、`wells history sources --enable <provider>` 或 `history.import_enable` 啟用之前，Wells 不會讀取 `~/.claude` 或 `~/.codex`。來源根目錄預設為 `$HOME/.claude/projects` 與 `$HOME/.codex/sessions`，可用 `WELLS_CLAUDE_HISTORY_DIR`、`WELLS_CODEX_HISTORY_DIR` 覆寫；測試一律使用覆寫後的 fixture 目錄。
- **唯讀**：只以唯讀方式開檔，從不寫入、移動或刪除供應商目錄。不跟隨符號連結的目錄。每個來源最多索引 5000 個檔案（依修改時間保留最新的），每個檔案只讀前 256 KiB。
- **索引**：`<state_dir>/provider_history.json`（`version: 1`）只存來源開關、id、路徑、標題（第一個使用者提示，已遮蔽並截斷到 120 字元）、cwd、模型、時間、大小、mtime、格式與解析狀態，不存對話內容。以原子寫入；損毀或版本不支援時改名為 `.corrupt` 並提示。路徑、大小與 mtime 都沒變的檔案不會重讀。停用來源會移除該來源的列；「Forget imported」（Settings；`history.forget`、`wells history forget`）刪除整份索引並關閉所有來源。
- **解析**：每個供應商一個寬鬆的解析器，只讀需要的欄位，跳過不認識或壞掉的行。每個檔案記錄解析狀態：`ok`、`partial`（有被跳過的行）、`unrecognized`（沒有任何可辨識的行）、`unreadable`（讀檔失敗）。session id 缺少時，Claude 用檔名，Codex 用檔名結尾的 UUID。Codex 舊版缺 cwd 時，從 `<environment_context>` 的 `<cwd>` 取得。
- **合併**：Wells 記錄與匯入項目以（供應商，原始 session id）為鍵合併。同一鍵只有一列，同時顯示「Wells」與供應商徽章；多筆 Wells 記錄指向同一對話時保留最新的一筆。沒有 resume id 的 Wells 記錄各自成列。排序依最後活動時間（Wells 記錄取最後一筆稽核事件，匯入項目取檔案 mtime 與最後時間戳中較晚者）。
- **History 面板**：新增預設的 **All** 分頁（原本的 Sessions、Teams 分頁不變），提供來源（All／Wells／Imported）、供應商、資料夾（預設為目前 Space 的資料夾，可切換為所有資料夾）篩選與搜尋。右側詳細窗格顯示唯讀預覽、來源路徑，以及檔案遺失、解析錯誤、缺少 cwd 的提示。F55 佔位卡的「Open history (⌘Y)」仍以 session 名稱預填搜尋。
- **預覽與隱私**：預覽只在選取某列時讀取原檔，最多 12 則訊息，每則 600 字元，總計 4000 字元。API 金鑰（`sk-`、`ghp_`、`github_pat_`、`AKIA`、`xox?-`、`AIza`）、JWT、`Bearer` 權杖、私鑰區塊，以及 `password=`、`token:`、`api_key=` 之類的鍵值都會替換為 `[REDACTED]`。
- **恢復**：只有使用者明確要求才會恢復。點 Resume 後要再點 Confirm；`history.resume` 動作只會選取該列並打開確認，不會直接啟動。確認後以該列組出 `ClosedSession`，交給 F55 的 `plan_session`：已有相同 resume id 的執行中 session 就重新掛載；否則以 adapter 的 resume 參數（`claude --resume <id>`、`codex resume <id>`）在原 cwd 開新分頁，經 `BackendCommand::ResumeIntoPane` 由 daemon 再檢查一次。CLI 不在 login PATH、資料夾不存在或 daemon 離線時，不開分頁，在詳細窗格說明原因。另提供「Copy resume command」，複製 `cd '<cwd>' && <cli> <resume args>`。
- **CLI**：`wells history` 不帶子指令時行為不變。新增 `wells history sources`、`scan`、`merged`、`show`、`forget`。`show` 只輸出遮蔽後的預覽與 resume 指令，不會啟動任何程序。
- **動作**：`history.open`（可選 `query`）、`history.import_enable`（必填 `provider`，可選 `enabled`）、`history.forget`、`history.resume`（必填 `provider` 與 `id`，只打開確認）。

## Consequences

- **Positive**：在 Wells 之外開始的 Claude Code 與 Codex 對話，可以在同一個面板中找到、預覽並在原資料夾恢復；同一段對話只出現一次。
- **Trade-offs / Risks**：只支援 Claude Code 與 Codex 的本機格式；其他供應商（Gemini、Cursor、opencode 等）只會透過 Wells 自己的記錄出現。遮蔽採樣式比對，無法保證抓到所有秘密；索引中的標題同樣經過遮蔽。只讀檔案開頭，很長的對話預覽只涵蓋前段。
- **Verification**：`wells_core::provider_history` 單元測試涵蓋各版本格式解析、壞行與未知行、遮蔽、索引原子寫入與 `.corrupt`、停用來源不讀檔、增量掃描、合併去重與篩選排序。`ui::provider_history_tests` 以 GPUI headless 測試首次提示、合併列與雙徽章、預覽遮蔽、確認後才恢復、缺 CLI／缺資料夾的說明、複製指令與 Forget。`crates/wells-cli/tests/provider_history_cli.rs` 以 `TestSandbox` 與 fixture 目錄驗證 CLI；`crates/wells-app/tests/provider_history_resume.rs` 以真實 daemon 與假 CLI（PATH 只有假 CLI 目錄加 `/usr/bin:/bin`）驗證恢復只啟動一份。
