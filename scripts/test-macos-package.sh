#!/usr/bin/env bash
set -euo pipefail

usage() {
  echo "Usage: $0 [--smoke]"
}

smoke=0
if [[ "${1:-}" == "--smoke" && "$#" -eq 1 ]]; then
  smoke=1
elif [[ "$#" -ne 0 ]]; then
  usage >&2
  exit 2
fi

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
tmp_root="$(mktemp -d "${TMPDIR:-/tmp}/wells-package-test.XXXXXX")"
cleanup() { rm -rf "$tmp_root"; }
trap cleanup EXIT

if [[ "$smoke" -eq 1 ]]; then
  source_target="${CARGO_TARGET_DIR:-$repo_root/target}"
  export CARGO_TARGET_DIR="$tmp_root/target"
  export WELLS_DIST_DIR="$tmp_root/dist"
  unset WELLS_SIGN_IDENTITY WELLS_NOTARY_PROFILE
  mkdir -p "$CARGO_TARGET_DIR/release"
  for binary in wells wells-app; do
    source="$source_target/debug/$binary"
    [[ -x "$source" ]] || { echo "Missing debug binary: $source" >&2; exit 1; }
    cp "$source" "$CARGO_TARGET_DIR/release/$binary"
  done
  "$repo_root/scripts/package-macos.sh" --skip-build
fi

dist="${WELLS_DIST_DIR:-$repo_root/dist}"
version="$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\([^"]*\)"/\1/p' "$repo_root/Cargo.toml" | head -n 1)"
app_zip="$dist/Wells-$version-macos-arm64.zip"
cli_tar="$dist/wells-$version-macos-arm64.tar.gz"
checksums="$dist/SHA256SUMS"
feed_manifest="$dist/wells-update.json"
for artifact in "$app_zip" "$cli_tar" "$checksums" "$feed_manifest"; do
  [[ -f "$artifact" ]] || { echo "Missing package artifact: $artifact" >&2; exit 1; }
done

grep -F "$(basename "$app_zip")" "$checksums" >/dev/null
grep -F "$(basename "$cli_tar")" "$checksums" >/dev/null
(cd "$dist" && shasum -a 256 -c SHA256SUMS)
app_sha="$(shasum -a 256 "$app_zip" | awk '{print $1}')"
grep -F "\"sha256\": \"$app_sha\"" "$feed_manifest" >/dev/null || { echo "Feed manifest digest does not match $app_zip" >&2; exit 1; }
grep -F "\"archive\": \"$(basename "$app_zip")\"" "$feed_manifest" >/dev/null || { echo "Feed manifest names the wrong archive" >&2; exit 1; }
grep -F "\"version\": \"$version\"" "$feed_manifest" >/dev/null || { echo "Feed manifest version mismatch" >&2; exit 1; }

mkdir -p "$tmp_root/unpacked-app" "$tmp_root/unpacked-cli"
ditto -x -k "$app_zip" "$tmp_root/unpacked-app"
tar -xzf "$cli_tar" -C "$tmp_root/unpacked-cli"
app="$tmp_root/unpacked-app/Wells.app"
app_cli="$app/Contents/MacOS/wells"
archive_cli="$tmp_root/unpacked-cli/wells"
gui="$app/Contents/MacOS/wells-app"
for file in "$app_cli" "$archive_cli" "$gui"; do
  [[ -x "$file" ]] || { echo "Missing executable: $file" >&2; exit 1; }
done

cmp -s "$app_cli" "$archive_cli" || { echo "App and CLI archive binaries differ" >&2; exit 1; }
codesign --verify --strict "$archive_cli"
for file in "$app_cli" "$gui" "$archive_cli"; do
  archs="$(lipo -archs "$file")"
  [[ "$archs" == "arm64" ]] || { echo "Unexpected architecture for $file: $archs" >&2; exit 1; }
done
codesign --verify --deep --strict "$app"
/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$app/Contents/Info.plist" | grep -Fx wells-app >/dev/null
/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$app/Contents/Info.plist" | grep -Fx "$version" >/dev/null

expected_version="wells $version"
cli_version="$("$archive_cli" --version)"
app_cli_version="$("$app_cli" --version)"
[[ "$cli_version" == "$expected_version" || "$cli_version" == "$expected_version+"* ]] || { echo "CLI version mismatch: $cli_version" >&2; exit 1; }
[[ "$app_cli_version" == "$cli_version" ]] || { echo "App CLI version mismatch: $app_cli_version" >&2; exit 1; }
cli_protocol="$("$archive_cli" --protocol-version)"
app_cli_protocol="$("$app_cli" --protocol-version)"
[[ -n "$cli_protocol" && "$cli_protocol" == "$app_cli_protocol" ]] || { echo "Protocol version mismatch or empty protocol version" >&2; exit 1; }
echo "macOS package smoke test passed"
