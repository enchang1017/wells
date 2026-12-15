# F32 — 圖片及檔案貼上

- **Status**: `done`
- **Dependencies**: F31
- **ADR**: [ADR-0018](../docs/adr/ADR-0018-terminal-search-ime-and-text-precision.md)

## Definition of Done

- [x] 剪貼簿或拖放檔案至指定終端，預覽與取消
- [x] 測試特殊路徑、多檔、過大圖片、清理及遠端不可用提示
- [x] 先審查相關 ADR，為純邏輯及失敗分支補單元測試，跨程序行為以 TestSandbox 驗證，記錄實際驗收結果。

## 實作摘要

- **媒體與檔案貼上核心模組（`crates/wells-app/src/media.rs`，由 `crates/wells-app/src/lib.rs` 匯出）**：
  - **POSIX shell-safe 路徑轉義**：實作 `shell_escape_str`、`shell_escape_path`、`format_paths_for_terminal` 與 `encode_paths_for_pty`，安全處理空白、單引號（`'`）、雙引號（`"`）、`$`、反引號、括號、glob 萬用字元（`* ? [ ]`）、前導 `-`、Unicode/CJK/Emoji，並對含換行／控制字元之路徑使用單行 ANSI-C `$'...'` 轉義避免誤觸 Enter 或破壞 Bracketed Paste；多檔以單一空白串接，並依目標終端 `?2004h` 狀態自動包裹 `\x1b[200~...\x1b[201~`。
  - **剪貼簿圖片安全暫存與清理**：實作 `stage_clipboard_image`、`stage_clipboard_image_in`、`StagedMediaTracker` 與 `cleanup_staged_media` / `cleanup_staged_media_at`。在寫檔前嚴格檢查大小上限（預設 `MAX_PASTED_IMAGE_BYTES = 16 MiB`），超限回傳 `MediaPasteError::ImageTooLarge` 且零部分檔案寫入；有效圖片寫入私有 `0700` 目錄與 `0600` 檔案並解析 PNG/GIF/JPEG 尺寸；支援預覽取消即時刪檔、啟動 TTL 過期清理（預設 6 小時，且僅清理 `wells-paste-` 前綴檔案）及 view/tracker drop 清理。
  - **遠端終端保護**：實作 `detect_remote_machine` 與 `check_media_paste_target`，自動辨識遠端 Space（`WorkspaceSpace::machine`）、遠端 Session label（`machine` / `remote_machine` / `remote=true`）與聯邦位址／ID 前綴（`<machine>:<target>`），拒絕將本機路徑或暫存圖片貼入遠端終端並回傳明確提示 `MediaPasteError::RemoteTargetUnsupported`。
  - **剪貼簿內容分流**：實作 `extract_clipboard_payload`，優先解析 GPUI `ClipboardEntry::ExternalPaths`（避免 macOS Finder 附加的純文字 fallback 搶走檔案貼上）與 `ClipboardEntry::Image`，一般純文字則維持原有即時貼上行為。
- **GPUI 指定窗格拖放、預覽確認與錯誤提示（`crates/wells-app/src/ui.rs`）**：
  - 於每個終端窗格容器（`pane-{id}`）掛載 `.drag_over::<ExternalPaths>` 視覺回饋與 `.on_drop::<ExternalPaths>`，精準鎖定被拖放的目標窗格（而非盲目使用其他窗格）。
  - 升級終端 `⌘V` 處理流程，偵測剪貼簿檔案或圖片時進入預覽確認階段；在目標窗格底部渲染精巧不重疊的 `media-paste-preview` 卡片（顯示目標 session、檔案清單／圖片尺寸與大小、轉義後 payload 預覽、`Cancel` / `Esc` 與 `Paste` / `Enter`），預覽期間完全隔離滾輪、按鍵與 IME 輸入避免洩漏至 PTY。
  - 針對過大圖片與遠端終端顯示可關閉的 `media-paste-error` 橫幅（支援點擊 `media-paste-error-dismiss` 或 `Esc` 關閉），零位元組送入 PTY 且零暫存檔洩漏。

## 驗收記錄

- `cargo test -p wells-app --lib media`：8/8 單元測試通過（涵蓋特殊路徑／控制字元轉義、多檔串接與 Bracketed Paste、PNG/JPEG 暫存與 `0700`/`0600` 權限、過大圖片零寫檔拒絕、取消即時刪檔與 drop 清理、TTL 過期清理保留未過期與無關檔案、本地／遠端目標守門、剪貼簿優先級解析與錯誤提示模型）。
- `./scripts/gui-visual.sh headless`：14/14 GUI 互動回歸測試 + 1/1 modal 鍵盤測試通過（含 `gui_regression_f32_drop_and_clipboard_image_preview_cancel_confirm_and_layout` 與 `gui_regression_f32_oversized_image_and_remote_target_rejection`，驗證多窗格精準拖放路由、`1280x820` 與 `720x520` 無重疊版面、預覽期間滾輪／按鍵隔離、取消零送出與即時刪檔、確認送出正確 Bracketed Paste 路徑、過大圖片與遠端 Space／遠端 label 拒絕提示）。
- `cargo test -p wells-app --test app_daemon_sync f32_media`：1/1 `TestSandbox` 真實 daemon + 活體 macOS PTY 端到端測試通過（驗證暫存 PNG 與含空白／單引號／`$HOME`／中文方括號之多檔路徑在真實 shell PTY 正確解析還原且清理後零殘留）。
- `RUSTFLAGS="-D warnings" cargo clippy -p wells-app --features gui-visual --all-targets -- -D warnings`：0 warnings。
- `./scripts/verify.sh`：全 workspace 格式檢查、clippy `-D warnings`、unit tests（`wells-app` 127 passed 等共 426 unit tests）、integration tests（含 `app_daemon_sync` 17 passed）與 `/tmp/w-*` 殘留檢查 6/6 全數通過。
