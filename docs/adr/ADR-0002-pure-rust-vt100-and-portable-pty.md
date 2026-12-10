# ADR-0002: 採用純 Rust VT100 與 `portable-pty` 作為 macOS 終端引擎

- **Status**: Accepted
- **Date**: 2026-12-10
- **Related Features**: `F03`, `F04`, `F07`

## Context
Daemon 必須在背景解析子進程輸出、維護終端畫面與 scrollback，讓 `wells read` 輸出乾淨可讀文字、並讓 `wells attach` 立即還原當前螢幕狀態。同時第一階段希望在 macOS Apple Silicon 上以零外部非 Rust 工具鏈快速迭代。

## Options Considered
1. **純 Rust `vt100` + `portable-pty`**：
   - 優點：零 Zig/C FFI 建置負擔、`cargo test` 編譯快；`vt100` 原生提供 `contents()`（純文字讀取）與 `contents_formatted()`（attach 畫面還原）及 scrollback；`portable-pty` 在 macOS arm64 穩定成熟。
   - 缺點：少數極新終端擴充（如 Kitty graphics protocol）支援度不如 Ghostty。
2. **接入 `libghostty-vt`（Zig/C FFI）**：
   - 優點：與官方 `herdr` 技術棧最接近、終端相容性極高。
   - 缺點：初期導入 Zig 工具鏈、FFI 綁定與跨版本維護成本高，拖慢 Phase 1 核心協議與測試建設。

## Decision
Phase 1 與 Phase 2 採用 **純 Rust `vt100`（配合 256 KB raw ring buffer）+ `portable-pty`**，並在 `wells-core` 內部將終端畫面引擎封裝在清晰 trait / module 介面後，保留未來 Phase 3 必要時抽換為 `libghostty-vt` 的彈性。

所有子進程一律透過獨立 process group 啟動，終止時由 `killpg(-pgid, SIGTERM)` 並在寬限期後升級 `SIGKILL`，防止 macOS 留下孤兒進程。

## Consequences
- **Positive**: 單一 `cargo` 工具鏈即可完成所有編譯與測試，大幅降低開發與 CI 成本。
- **Trade-offs / Risks**: 需透過單元測試確認 `vt100` 在 ANSI 游標移動、resize 與高吞吐量輸出下行為穩定。
- **Verification**:
  - Unit tests：`vt100` 畫面渲染、scrollback 截斷、raw ring buffer 環狀覆寫。
  - Integration tests：實機 macOS PTY 互動、`SIGWINCH` resize、頑固進程樹 `killpg` 零孤兒驗證。
