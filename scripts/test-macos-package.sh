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
dmg_mount="$tmp_root/dmg-mount"
dmg_attached=0
detach_dmg() {
  if [[ "$dmg_attached" -eq 1 ]]; then
    hdiutil detach -quiet "$dmg_mount" || hdiutil detach -quiet -force "$dmg_mount" || true
    dmg_attached=0
  fi
}
cleanup() {
  detach_dmg
  if mount | grep -F " on $dmg_mount " >/dev/null; then
    echo "DMG is still mounted at $dmg_mount; leaving $tmp_root in place" >&2
    return
  fi
  rm -rf "$tmp_root"
}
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
app_dmg="$dist/Wells-$version-macos-arm64.dmg"
cli_tar="$dist/wells-$version-macos-arm64.tar.gz"
checksums="$dist/SHA256SUMS"
feed_manifest="$dist/wells-update.json"
for artifact in "$app_dmg" "$app_zip" "$cli_tar" "$checksums" "$feed_manifest"; do
  [[ -f "$artifact" ]] || { echo "Missing package artifact: $artifact" >&2; exit 1; }
done

grep -F "$(basename "$app_dmg")" "$checksums" >/dev/null
grep -F "$(basename "$app_zip")" "$checksums" >/dev/null
grep -F "$(basename "$cli_tar")" "$checksums" >/dev/null
(cd "$dist" && shasum -a 256 -c SHA256SUMS)
app_sha="$(shasum -a 256 "$app_zip" | awk '{print $1}')"
grep -F "\"sha256\": \"$app_sha\"" "$feed_manifest" >/dev/null || { echo "Feed manifest digest does not match $app_zip" >&2; exit 1; }
archive_ref="${WELLS_UPDATE_ARCHIVE_URL:-$(basename "$app_zip")}"
grep -F "\"archive\": \"$archive_ref\"" "$feed_manifest" >/dev/null || { echo "Feed manifest names the wrong archive (expected $archive_ref)" >&2; exit 1; }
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
hdiutil imageinfo "$app_dmg" 2>/dev/null | grep -E '^Format: UDZO$' >/dev/null || { echo "DMG is not a UDZO image" >&2; exit 1; }
mkdir -p "$dmg_mount"
hdiutil attach -quiet -nobrowse -readonly -noautoopen -mountpoint "$dmg_mount" "$app_dmg"
dmg_attached=1
dmg_app="$dmg_mount/Wells.app"
[[ -d "$dmg_app" ]] || { echo "DMG does not contain Wells.app" >&2; exit 1; }
[[ -L "$dmg_mount/Applications" && "$(readlink "$dmg_mount/Applications")" == /Applications ]] || { echo "DMG is missing the Applications symlink" >&2; exit 1; }
/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$dmg_app/Contents/Info.plist" | grep -Fx dev.wells.app >/dev/null || { echo "DMG app has the wrong bundle id" >&2; exit 1; }
/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$dmg_app/Contents/Info.plist" | grep -Fx "$version" >/dev/null || { echo "DMG app version mismatch" >&2; exit 1; }
codesign --verify --deep --strict "$dmg_app"
cmp -s "$dmg_app/Contents/MacOS/wells" "$app_cli" || { echo "DMG and ZIP app binaries differ" >&2; exit 1; }
cmp -s "$dmg_app/Contents/MacOS/wells-app" "$gui" || { echo "DMG and ZIP app binaries differ" >&2; exit 1; }
detach_dmg
echo "macOS package smoke test passed"
