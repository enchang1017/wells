# F59 — 供應商工作階段歷史與恢復

- **Status**: `done`
- **Dependencies**: F39, F49

## Definition of Done

- [x] ⌘Y 整合使用者選擇匯入的歷史與 Wells 記錄，依供應商與原始 ID 去重
- [x] 只讀預覽、明確恢復、資料來源與缺失提示，驗證隱私及不同版本格式
- [x] 補齊單元與 TestSandbox 整合測試，記錄對照原工作流的驗收結果。

## 與現行行為的對照

原本的 `⌘Y` 只列出 Wells 自己的 session 記錄（Sessions、Teams 分頁，ADR-0012）。在 Wells 之外用 Claude Code 或 Codex 開過的對話不會出現，只能自己到終端機裡找 id 再執行 `claude --resume <id>`。F59 在 History 新增預設的 **All** 分頁，把使用者選擇匯入的供應商歷史和 Wells 記錄合在一起，原本的 Sessions、Teams 分頁與 Revive 不變。`wells history` 不帶子指令時的輸出也不變。

## 驗收（2026-12-20）

決策記錄於 [ADR-0043](../docs/adr/ADR-0043-provider-session-history.md)（延伸 ADR-0012、ADR-0023、ADR-0036、ADR-0042）。

- **選擇加入**：`~/.claude/projects` 與 `~/.codex/sessions` 預設不讀取。啟用方式有四種：History › All 的首次提示（Import Claude Code、Import Codex、Not now）、Settings › Workspace 的「History import」開關、`wells history sources --enable claude|codex`，以及 `wells desktop run history.import_enable --param provider=claude`。根目錄可用 `WELLS_CLAUDE_HISTORY_DIR`、`WELLS_CODEX_HISTORY_DIR` 覆寫，所有測試都用覆寫後的 fixture 目錄。
- **唯讀與索引**：`wells_core::provider_history` 以唯讀方式開檔，不跟隨符號連結的目錄，每個來源最多 5000 個檔案，每個檔案只讀前 256 KiB（舊版 Codex 單一 JSON 檔最多 4 MiB）。`<state_dir>/provider_history.json` 只存 id、路徑、遮蔽後的標題、cwd、模型、時間、大小、mtime、格式與解析狀態，不存對話內容。寫入是原子的；損毀或版本不支援時改名為 `.corrupt`。大小與 mtime 沒變的檔案不重讀。
- **格式**：Claude Code JSONL（`sessionId`、`cwd`、`timestamp`、`summary`、`isMeta`、tool 結果），Codex 新版包裝格式（`session_meta`／`turn_context`／`response_item`，`event_msg` 不重複計算）、舊版 JSONL（第一行 `{id, timestamp}`，cwd 取自 `<environment_context>`）與更早的 `{session, items}` JSON。不認識或壞掉的行記為 `partial`，完全不認識的檔案記為 `unrecognized`，讀不到則記為 `unreadable`。
- **合併**：以（供應商，原始 session id）去重。同一段對話只有一列，徽章顯示「Wells」與「Claude Code」或「Codex」；多筆 Wells 記錄指向同一對話時保留最新的一筆。依最後活動時間排序。篩選來源（All／Wells／Imported）、供應商、資料夾（預設為目前 Space 的資料夾，可切換 All folders）與搜尋文字。
- **預覽與隱私**：選取一列時才讀原檔，最多 12 則訊息、每則 600 字元、總計 4000 字元。`redact_secrets` 會遮蔽 `sk-`、`ghp_`、`github_pat_`、`AKIA`、`xox?-`、`AIza` 金鑰、JWT、`Bearer` 權杖、私鑰區塊，以及 `password=`、`token:`、`api_key=` 這類鍵值。詳細窗格顯示來源路徑、模型、格式，以及解析問題、檔案遺失、檔案在掃描後有變動、沒有記錄資料夾等提示。「Forget imported」（`history.forget`、`wells history forget`）刪除索引並關閉所有來源。
- **恢復**：Resume… 之後必須再按 Confirm resume。`history.resume` 動作只會選取該列並打開確認。確認後交給 F55 的 `plan_session` 與 `BackendCommand::ResumeIntoPane`：已有相同 resume id 的 session 在執行時直接切過去；否則在原資料夾開新分頁，以 adapter 的 resume 參數啟動（`claude --resume <id>`、`codex resume <id>`），daemon 端會再檢查一次。CLI 不在 login PATH、資料夾已不存在或 daemon 離線時不開分頁，在詳細窗格說明原因。「Copy resume command」複製 `cd '<cwd>' && <cli> <resume args>`。F55 佔位卡的「Open history (⌘Y)」改開 All 分頁並切到 All folders，仍以 session 名稱預填搜尋。
- **CLI 與動作**：`wells history sources|scan|merged|show|forget`；`history.open`、`history.import_enable`、`history.forget`、`history.resume`。
- **文件**：`crates/wells-cli/assets/SKILL.md`、`docs/herdr-migration.md`（新增 provider session history 列，標為 partial）、`README.md`。

### 測試

- **Unit**（`cargo test -p wells-core --lib provider_history`）：14 passed。涵蓋 Claude 各種行（meta、指令區塊、tool 結果、壞行、陣列行）、summary 標題與被截斷的最後一行、Codex 包裝格式／舊版 JSONL／舊版 JSON／未知格式、RFC 3339 與時區、遮蔽（金鑰、權杖、鍵值、私鑰、JWT，一般文字不變）、根目錄預設值與環境變數覆寫、未啟用時不讀檔且掃描不改動供應商目錄（逐檔比對位元組）、停用與 Forget、目錄深度／符號連結／缺根目錄／壞檔、`.corrupt` 與未來版本、預覽上限與遮蔽及檔案變動／遺失提示、合併去重與篩選排序、resume 指令與引號。
- **GPUI**（`cargo test -p wells-app --lib ui::provider_history_tests`）：4 passed。
  - `cmd_y_reads_nothing_until_a_source_is_chosen_then_merges_one_row_per_conversation`：實際送出 `⌘Y`，All 分頁顯示首次提示，索引檔不存在，只有一列「Wells」；點 Import Claude Code 後 Codex 仍未讀取，同一列變成「Wells」＋「Claude Code」；切回 Sessions 分頁後 `⌘Y` 保留該分頁。
  - `previews_are_read_only_and_redacted_and_resume_waits_for_confirm`：預覽內容為 `Use API key [REDACTED] here`，原檔位元組不變；點 Resume… 不送出任何東西，點 Confirm resume 後才送出 sandbox 內的假 `claude --resume c-f59`，cwd 為原資料夾、沒有 team，焦點在新分頁。
  - `running_copies_missing_folders_and_missing_clis_never_spawn`：資料夾已刪除、claude 不在 PATH 都只顯示說明；已有相同 resume id 的執行中 session 時切換過去，不送出 resume。
  - `copy_forget_and_missing_files_are_explained`：複製 `cd /gone/folder && codex resume <id>`；檔案刪除後預覽標記為 missing；不支援的 provider 回錯誤；`history.forget` 刪除索引並重新顯示首次提示。
- **Integration**
  - `crates/wells-cli/tests/provider_history_cli.rs`（TestSandbox、HOME 與兩個根目錄都指向 sandbox、PATH 為 `/usr/bin:/bin`）：2 passed。啟用前 `merged` 只有 Wells 列且沒有索引檔；啟用 Claude 後合併成一列並給出 resume 指令；Codex 依供應商與資料夾篩選、依文字搜尋；重新掃描沒有重讀任何檔案；索引內沒有對話內容；供應商目錄前後位元組相同。`show` 遮蔽 `sk-proj-…`；未匯入的供應商提示 `--enable codex`；`forget` 後全部關閉；不帶子指令的 `wells history --limit 1` 照常運作。
  - `crates/wells-app/tests/provider_history_resume.rs`（TestSandbox＋真實 daemon，PATH 只有假 CLI 目錄加 `/usr/bin:/bin`）：2 passed。匯入的 Claude 對話以假 CLI 在原資料夾啟動（輸出 `FAKE-CLAUDE --resume c-f59-int`，沒有 team）；之後的計畫變成重新掛載，第二次送出 `ResumeIntoPane` 得到 `PaneMatchedRunning`，執行中只有 1 份。缺 CLI 與資料夾已刪除時判定為 `MissingCli`、`CwdMissing`，daemon 中沒有任何 session。
- **手動（隔離環境）**：以 scratchpad 內的 `HOME`、`WELLS_STATE_DIR`、`WELLS_LOG_DIR`、`WELLS_SOCKET`，與指向合成 fixture 的 `WELLS_CLAUDE_HISTORY_DIR`／`WELLS_CODEX_HISTORY_DIR` 執行 debug 版 `wells`：`history sources` 兩者皆 off；`--enable claude` 後 1 筆；`merged` 標題顯示 `Fix it password=[REDACTED]`；`show` 印出遮蔽後的預覽與 `resume: cd /tmp && claude --resume c-1`；`forget` 後 `wells history` 照常；`--enable gemini` 回錯誤（結束碼 1）。沒有讀取真實的 `~/.claude` 或 `~/.codex`。App 畫面由 GPUI headless 測試覆蓋。
- **`./scripts/verify.sh`**：6 個關卡全數通過。fmt、clippy（`-D warnings`）0 警告；unit／bin 895 passed（其中 `wells-app` lib 415、`wells-core` lib 342）；integration 221 passed；沒有殘留的 `/tmp/w-*`。

### 已知限制

- 只支援 Claude Code 與 Codex 的本機格式。Gemini、Cursor、opencode 等只會透過 Wells 自己的記錄出現。
- 遮蔽是樣式比對，無法保證抓到所有秘密。
- 每個檔案只讀前 256 KiB，很長的對話預覽只涵蓋前段；超過 4 MiB 的舊版 Codex JSON 檔會記為無法辨識。
- 每個來源最多索引最新的 5000 個檔案。
- 從 History 恢復時不會重新加入原本的團隊；需要團隊時請用 Teams 分頁的 Revive Team。
- 沒有記錄 cwd 的對話無法原地恢復，只能複製 resume 指令。
- 合併列表在每次重繪時計算，匯入數千筆時開啟 History 會稍慢。
