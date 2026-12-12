#!/usr/bin/env bash
# Build the Safari containing app from this repository.
#
#   scripts/make-safari-extension.sh [--dry-run]
#
# What it does, in order:
#   1. Checks the inputs it needs (extension sources, Swift bridge, entitlements).
#   2. Runs `xcrun safari-web-extension-converter` on `extension/` to generate
#      the Xcode project (app name Movie Party, bundle com.movieparty.safari).
#   3. Replaces the generated native handler and the generated app entry source
#      with ours (the project references both paths, so the build picks them up),
#      and names our least-privilege entitlements to xcodebuild.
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
  echo "+ replace the converter's @main source with safari/MoviePartyApp.swift"
  echo "+ cp safari/SafariWebExtensionHandler.swift \"$OUT/$APP_NAME/SafariWebExtensionHandler.swift\""
  echo "+ xcodebuild -project \"$OUT/$APP_NAME/$APP_NAME.xcodeproj\" -scheme \"$APP_NAME\" -configuration Release CODE_SIGN_ENTITLEMENTS=... build"
  echo "dry run — nothing built."
  exit 0
fi
[[ -n "$PROJECT_DIR" ]] || fail "converter did not create the expected project directory"

# Our bridge replaces the converter's placeholder handler (the generated project
# already references this file name, so target membership is preserved).
cp "$ROOT/safari/SafariWebExtensionHandler.swift" "$PROJECT_DIR/SafariWebExtensionHandler.swift"

# One @main per app target. The converter writes its template app source and the
# project references that exact path, so replacement in place is what puts our
# containing app in the build; a new file would sit in the folder unreferenced.
entry_sources=()
while IFS= read -r candidate; do entry_sources+=("$candidate"); done < <(
  grep -rl '^@main' "$PROJECT_DIR" --include='*.swift' || true
)
if [[ ${#entry_sources[@]} -ne 1 ]]; then
  fail "expected one generated @main source in $PROJECT_DIR, found ${#entry_sources[@]}: ${entry_sources[*]:-none}. Replace it by hand with safari/MoviePartyApp.swift, or re-run the converter."
fi
cp "$ROOT/safari/MoviePartyApp.swift" "${entry_sources[0]}"
echo "make-safari-extension: containing app source is ${entry_sources[0]##*/}"

# The entitlements file must be named to the build, not merely present: the
# generated project has no CODE_SIGN_ENTITLEMENTS of its own. Passing it here
# covers the containing app and the extension, which both need only the sandbox
# and an outbound loopback connection.
run xcodebuild -project "$PROJECT_DIR/$APP_NAME.xcodeproj" \
  -scheme "$APP_NAME" \
  -configuration Release \
  CODE_SIGN_ENTITLEMENTS="$ROOT/safari/MovieParty.entitlements" \
  build

echo "make-safari-extension: built. Open the app once, then enable the"
echo "extension in Safari › Settings › Extensions and allow the provider sites."
