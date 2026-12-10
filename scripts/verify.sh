#!/usr/bin/env bash
set -euo pipefail

# Ensure ~/.cargo/bin is on PATH for non-login shells on macOS.
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"

if ! command -v cargo >/dev/null 2>&1; then
  echo "error: cargo not found on PATH. Install Rust via rustup first:" >&2
  echo "  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh" >&2
  exit 127
fi

echo "==> [1/6] Shell static syntax check"
bash -n scripts/*.sh .githooks/pre-commit .githooks/pre-push
if command -v shellcheck >/dev/null 2>&1; then
  shellcheck scripts/*.sh .githooks/pre-commit .githooks/pre-push
fi

echo "==> [2/6] Checking formatting (cargo fmt)"
cargo fmt --all -- --check

echo "==> [3/6] Running Rust static analysis (cargo clippy + rustc -D warnings)"
RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets -- -D warnings

echo "==> [4/6] Running unit tests (lib + bins)"
cargo test --workspace --lib --bins

echo "==> [5/6] Running integration tests (tests/*)"
cargo test --workspace --test '*'

echo "==> [6/6] Checking for leftover sandbox temp directories (/tmp/w-*)"
leftover=$(find /tmp -maxdepth 1 -name 'w-*' -user "$(id -un)" -mmin -5 2>/dev/null || true)
if [ -n "$leftover" ]; then
  echo "warning: detected recent /tmp/w-* directories:" >&2
  echo "$leftover" >&2
  exit 1
fi

echo "==> All verification gates passed!"
