#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SKIP_BUILD=0
for arg in "$@"; do
  case "$arg" in
    --skip-build) SKIP_BUILD=1 ;;
    -h|--help)
      echo "Usage: $0 [--skip-build]"
      echo "Builds and bundles target/release/Wells.app for macOS."
      exit 0
      ;;
    *) echo "Unknown argument: $arg" >&2; exit 1 ;;
  esac
done

cd "$ROOT_DIR"
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT_DIR/target}"
case "$TARGET_DIR" in /*) ;; *) TARGET_DIR="$ROOT_DIR/$TARGET_DIR" ;; esac
RELEASE_DIR="$TARGET_DIR/release"
VERSION="$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n 1)"
if [[ -z "$VERSION" ]]; then
  echo "Could not read [workspace.package].version from Cargo.toml" >&2
  exit 1
fi

if [[ "$SKIP_BUILD" -eq 0 ]]; then
  echo "Building wells-cli and wells-app (release)..."
  cargo build --locked --release -p wells-cli -p wells-app
fi

APP_BIN="$RELEASE_DIR/wells-app"
CLI_BIN="$RELEASE_DIR/wells"
for binary in "$APP_BIN" "$CLI_BIN"; do
  if [[ ! -x "$binary" ]]; then
    echo "Missing executable: $binary (run without --skip-build first)" >&2
    exit 1
  fi
done
CLI_VERSION="$("$CLI_BIN" --version 2>&1)" || { echo "Could not query CLI version" >&2; exit 1; }
if [[ "$CLI_VERSION" != "wells $VERSION" && "$CLI_VERSION" != "wells-cli $VERSION" ]]; then
  echo "CLI version mismatch: expected $VERSION, got '$CLI_VERSION'" >&2
  exit 1
fi

BUNDLE_DIR="$RELEASE_DIR/Wells.app"
CONTENTS_DIR="$BUNDLE_DIR/Contents"
MACOS_DIR="$CONTENTS_DIR/MacOS"
RESOURCES_DIR="$CONTENTS_DIR/Resources"
rm -rf "$BUNDLE_DIR"
mkdir -p "$MACOS_DIR" "$RESOURCES_DIR"
cp "$APP_BIN" "$MACOS_DIR/wells-app"
cp "$CLI_BIN" "$MACOS_DIR/wells"
chmod +x "$MACOS_DIR/wells-app" "$MACOS_DIR/wells"
ICON_PATH="$ROOT_DIR/assets/AppIcon.icns"
if [[ ! -f "$ICON_PATH" ]]; then echo "Missing icon: $ICON_PATH" >&2; exit 1; fi
cp "$ICON_PATH" "$RESOURCES_DIR/AppIcon.icns"
cat > "$CONTENTS_DIR/Info.plist" <<EOF_PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Wells</string>
  <key>CFBundleDisplayName</key><string>Wells</string>
  <key>CFBundleIdentifier</key><string>dev.wells.app</string>
  <key>CFBundleExecutable</key><string>wells-app</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>LSMinimumSystemVersion</key><string>14.0</string>
</dict>
</plist>
EOF_PLIST
if command -v plutil >/dev/null 2>&1; then plutil -lint "$CONTENTS_DIR/Info.plist"; fi
echo "Bundled macOS application: $BUNDLE_DIR"
