#!/usr/bin/env bash
# Build the Safari containing app from this repository.
#
#   scripts/make-safari-extension.sh [--dry-run]
#
# What it does, in order:
#   1. Checks the inputs it needs (extension sources, Swift bridge, entitlements).
#   2. Runs `xcrun safari-web-extension-converter` on `extension/` to generate
#      the Xcode project (app name Movie Party, bundle com.movieparty.safari).
#   3. Replaces the generated handler with our bridge and pins our entitlements,
#      so the packaged app dials the loopback endpoint and nothing more.
#   4. Builds with xcodebuild.
#
# Requirements: macOS with Xcode installed (xcodebuild + the converter).
# Without Xcode the script fails with the fix, except --dry-run, which only
# validates inputs and prints the commands it would run.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DRY_RUN=0
[[ "${1:-}" == "--dry-run" ]] && DRY_RUN=1

APP_NAME="Movie Party"
BUNDLE_ID="app.movieparty.safari"
OUT="$ROOT/target/safari"

fail() { echo "make-safari-extension: $*" >&2; exit 1; }

for input in \
  "$ROOT/extension/manifest.json" \
  "$ROOT/extension/core/companion.js" \
  "$ROOT/safari/SafariWebExtensionHandler.swift" \
  "$ROOT/safari/MoviePartyApp.swift" \
  "$ROOT/safari/MovieParty.entitlements"; do
  [[ -f "$input" ]] || fail "missing input $input"
done

if [[ "$DRY_RUN" == 1 ]]; then
  echo "dry run — inputs ok, these commands follow:"
else
  if ! xcrun safari-web-extension-converter --help >/dev/null 2>&1; then
    fail "Xcode is required (xcodebuild and safari-web-extension-converter). Install Xcode, then: xcode-select -s /Applications/Xcode.app/Contents/Developer"
  fi
fi

mkdir -p "$OUT"

run() {
  if [[ "$DRY_RUN" == 1 ]]; then echo "+ $*"; else "$@"; fi
}

run xcrun safari-web-extension-converter "$ROOT/extension" \
  --project-location "$OUT" \
  --app-name "$APP_NAME" \
  --bundle-identifier "$BUNDLE_ID" \
  --copy-resources \
  --no-prompt \
  --no-open

PROJECT_DIR="$(ls -d "$OUT/$APP_NAME" 2>/dev/null || true)"
if [[ "$DRY_RUN" == 1 ]]; then
  echo "+ cp safari/SafariWebExtensionHandler.swift \"$OUT/$APP_NAME/\""
  echo "+ cp safari/MoviePartyApp.swift \"$OUT/$APP_NAME/\""
  echo "+ cp safari/MovieParty.entitlements \"$OUT/$APP_NAME/\""
  echo "+ xcodebuild -project \"$OUT/$APP_NAME/$APP_NAME.xcodeproj\" -scheme \"$APP_NAME\" -configuration Release build"
  echo "dry run — nothing built."
  exit 0
fi
[[ -n "$PROJECT_DIR" ]] || fail "converter did not create the expected project directory"

# Our bridge replaces the converter's placeholder handler (same file name the
# generated project references), and the entitlements pin least privilege.
cp "$ROOT/safari/SafariWebExtensionHandler.swift" "$PROJECT_DIR/SafariWebExtensionHandler.swift"
cp "$ROOT/safari/MoviePartyApp.swift" "$PROJECT_DIR/MoviePartyApp.swift"
cp "$ROOT/safari/MovieParty.entitlements" "$PROJECT_DIR/MovieParty.entitlements"

run xcodebuild -project "$PROJECT_DIR/$APP_NAME.xcodeproj" \
  -scheme "$APP_NAME" \
  -configuration Release \
  build

echo "make-safari-extension: built. Open the app once, then enable the"
echo "extension in Safari › Settings › Extensions and allow the provider sites."
