#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

builtin_rs="crates/wells-core/src/skills/builtin.rs"
paths=(crates/wells-cli/assets/SKILL.md crates/wells-core/assets/skills/wells/SKILL.md)
split_marker="crates/wells-core/assets/skills/wells/references"
missing=0

for tag in $(git tag --list 'v*'); do
  if git cat-file -e "${tag}:${split_marker}" 2>/dev/null; then
    continue
  fi
  for path in "${paths[@]}"; do
    if ! git cat-file -e "${tag}:${path}" 2>/dev/null; then
      continue
    fi
    hash="$(git show "${tag}:${path}" | shasum -a 256 | cut -d' ' -f1)"
    if grep -q "\"${hash}\"" "$builtin_rs"; then
      echo "ok      ${tag} ${path} ${hash}"
    else
      echo "MISSING ${tag} ${path} ${hash}"
      missing=1
    fi
  done
done

if [ "$missing" -ne 0 ]; then
  echo "add the MISSING hashes to LEGACY_WELLS_SKILL_SHA256 in ${builtin_rs}" >&2
  exit 1
fi
echo "every released single-file Wells skill is in LEGACY_WELLS_SKILL_SHA256"
