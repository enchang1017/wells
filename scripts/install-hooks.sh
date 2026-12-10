#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(git rev-parse --show-toplevel)"
cd "$ROOT_DIR"

chmod +x .githooks/pre-commit .githooks/pre-push scripts/*.sh
git config core.hooksPath .githooks

echo "Git hooks installed successfully (core.hooksPath = .githooks)."
echo "  - pre-commit: shell check + fmt + clippy/rustc -D warnings + unit tests + integration tests + leak check"
echo "  - pre-push:   full verify.sh + doc-tests + full workspace build"
