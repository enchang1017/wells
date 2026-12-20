#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SKIP_BUILD=0
for arg in "$@"; do
  case "$arg" in
    --skip-build) SKIP_BUILD=1 ;;
    -h|--help)
      echo "Usage: $0 [--skip-build]"
      echo "Builds and packages an Apple Silicon Wells.app preview or notarized release."
      echo "Stable signing requires WELLS_SIGN_IDENTITY and WELLS_NOTARY_PROFILE."
      exit 0
      ;;
    *) echo "Unknown argument: $arg" >&2; exit 1 ;;
  esac
done

fail() { echo "package-macos: $*" >&2; exit 1; }
[[ "$(uname -s)" == Darwin ]] || fail "must run on macOS"
[[ "$(uname -m)" == arm64 ]] || fail "must run on Apple Silicon (arm64)"
command -v cargo >/dev/null 2>&1 || fail "cargo not found"
command -v ditto >/dev/null 2>&1 || fail "ditto not found"
command -v codesign >/dev/null 2>&1 || fail "codesign not found"
command -v shasum >/dev/null 2>&1 || fail "shasum not found"

cd "$ROOT_DIR"
VERSION="$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n 1)"
[[ -n "$VERSION" ]] || fail "could not read workspace package version"
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT_DIR/target}"
case "$TARGET_DIR" in /*) ;; *) TARGET_DIR="$ROOT_DIR/$TARGET_DIR" ;; esac
RELEASE_DIR="$TARGET_DIR/release"
DIST_DIR="${WELLS_DIST_DIR:-$ROOT_DIR/dist}"
case "$DIST_DIR" in /*) ;; *) DIST_DIR="$ROOT_DIR/$DIST_DIR" ;; esac
APP_PATH="$RELEASE_DIR/Wells.app"
CLI_PATH="$RELEASE_DIR/wells"
IDENTITY="${WELLS_SIGN_IDENTITY:-}"
PROFILE="${WELLS_NOTARY_PROFILE:-}"
if [[ -n "$IDENTITY" || -n "$PROFILE" ]]; then
  [[ -n "$IDENTITY" && -n "$PROFILE" ]] || fail "stable signing requires both WELLS_SIGN_IDENTITY and WELLS_NOTARY_PROFILE"
fi
STAGING_DIR="$(mktemp -d "${TMPDIR:-/tmp}/wells-package.XXXXXX")"
trap 'rm -rf "$STAGING_DIR"' EXIT
APP_ZIP="$DIST_DIR/Wells-$VERSION-macos-arm64.zip"
CLI_TAR="$DIST_DIR/wells-$VERSION-macos-arm64.tar.gz"

if [[ "$SKIP_BUILD" -eq 0 ]]; then
  export MACOSX_DEPLOYMENT_TARGET=14.0
  cargo build --locked --release -p wells-cli -p wells-app
fi
[[ -x "$CLI_PATH" ]] || fail "missing CLI at $CLI_PATH"
CLI_ARCHS="$(lipo -archs "$CLI_PATH")" || fail "could not inspect CLI architecture"
[[ "$CLI_ARCHS" == arm64 ]] || fail "CLI must contain only arm64, got: $CLI_ARCHS"
CLI_VERSION="$("$CLI_PATH" --version 2>&1)" || fail "could not query CLI version"
[[ "$CLI_VERSION" == "wells $VERSION" || "$CLI_VERSION" == "wells $VERSION+"* ]] || fail "CLI version mismatch (expected $VERSION, got '$CLI_VERSION')"

# The app bundle helper uses the same target dir. Run after compilation to
# create metadata from the workspace version and copy the exact CLI binary.
CARGO_TARGET_DIR="$TARGET_DIR" "$ROOT_DIR/scripts/bundle-macos-app.sh" --skip-build
[[ -d "$APP_PATH" ]] || fail "missing app bundle at $APP_PATH"
APP_ARCHS="$(lipo -archs "$APP_PATH/Contents/MacOS/wells-app")" || fail "could not inspect app architecture"
[[ "$APP_ARCHS" == arm64 ]] || fail "app must contain only arm64, got: $APP_ARCHS"
[[ -x "$APP_PATH/Contents/MacOS/wells" ]] || fail "app bundle is missing its sibling CLI"
[[ -x "$APP_PATH/Contents/MacOS/wells-app" ]] || fail "app bundle is missing its executable"
cmp -s "$CLI_PATH" "$APP_PATH/Contents/MacOS/wells" || fail "app and standalone packages would contain different CLI binaries"
BUNDLED_VERSION="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$APP_PATH/Contents/Info.plist")" || fail "could not read app version"
[[ "$BUNDLED_VERSION" == "$VERSION" ]] || fail "app version mismatch (expected $VERSION, got '$BUNDLED_VERSION')"

if [[ -n "$IDENTITY" ]]; then
  command -v xcrun >/dev/null 2>&1 || fail "xcrun not found"
  command -v spctl >/dev/null 2>&1 || fail "spctl not found"
  codesign --force --sign "$IDENTITY" --options runtime --timestamp "$APP_PATH/Contents/MacOS/wells"
  codesign --force --sign "$IDENTITY" --options runtime --timestamp "$APP_PATH"
  codesign --verify --deep --strict --verbose=2 "$APP_PATH"
  NOTARY_ZIP="$STAGING_DIR/Wells-$VERSION-macos-arm64.zip"
  ditto -c -k --sequesterRsrc --keepParent "$APP_PATH" "$NOTARY_ZIP"
  xcrun notarytool submit "$NOTARY_ZIP" --keychain-profile "$PROFILE" --wait
  xcrun stapler staple "$APP_PATH"
  xcrun stapler validate "$APP_PATH"
  spctl --assess --type execute --verbose=2 "$APP_PATH"
else
  # Preview signatures are intentionally ad hoc and do not imply notarization.
  codesign --force --sign - "$APP_PATH/Contents/MacOS/wells"
  codesign --force --sign - "$APP_PATH/Contents/MacOS/wells-app"
  codesign --force --sign - "$APP_PATH"
  codesign --verify --deep --strict --verbose=2 "$APP_PATH"
fi

mkdir -p "$DIST_DIR"
rm -f "$APP_ZIP" "$CLI_TAR"
ditto -c -k --sequesterRsrc --keepParent "$APP_PATH" "$APP_ZIP"
cp "$APP_PATH/Contents/MacOS/wells" "$STAGING_DIR/wells"
chmod +x "$STAGING_DIR/wells"
tar -C "$STAGING_DIR" -czf "$CLI_TAR" wells
(
  cd "$DIST_DIR"
  shasum -a 256 "$(basename "$APP_ZIP")" "$(basename "$CLI_TAR")" > SHA256SUMS
)
APP_SHA256="$(shasum -a 256 "$APP_ZIP" | awk '{print $1}')"
BUILD="${CLI_VERSION#"wells $VERSION"}"
BUILD="${BUILD#+}"
if [[ -n "$BUILD" ]]; then
  BUILD_JSON="\"$BUILD\""
else
  BUILD_JSON=null
fi
cat > "$DIST_DIR/wells-update.json" <<JSON
{
  "version": "$VERSION",
  "build": $BUILD_JSON,
  "archive": "$(basename "$APP_ZIP")",
  "sha256": "$APP_SHA256"
}
JSON
if [[ -n "$IDENTITY" ]]; then
  echo "Created stable packages: $APP_ZIP and $CLI_TAR"
else
  echo "Created preview packages (ad hoc signed; not notarized): $APP_ZIP and $CLI_TAR"
fi
