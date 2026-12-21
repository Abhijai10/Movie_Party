#!/usr/bin/env bash
# Prepare a real macOS Safari project. No signing, installing, or browser changes in --prepare-only.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
mode="${1:---build}"
case "$mode" in --dry-run|--prepare-only|--build) ;; *) echo 'Usage: make-safari-extension.sh [--dry-run|--prepare-only|--build]' >&2; exit 2;; esac
fail() { echo "make-safari-extension: $*" >&2; exit 1; }
for file in extension/manifest.json extension/core/companion.js safari/SafariWebExtensionHandler.swift safari/MoviePartyApp.swift safari/MovieParty.entitlements; do
  [[ -f "$root/$file" ]] || fail "missing $file"
done
if [[ "$mode" == --dry-run ]]; then
  echo 'Inputs found. --prepare-only generates both real macOS targets; --build additionally requires an authorized Apple development team. Nothing built.'
  exit 0
fi
if [[ "$mode" == --build && -z "${DEVELOPMENT_TEAM:-}" ]]; then
  fail 'No authorized DEVELOPMENT_TEAM selected. To prepare the project without signing, use --prepare-only.'
fi
xcrun --find safari-web-extension-converter >/dev/null || fail 'Select the full Xcode installation per command with DEVELOPER_DIR.'
base="${MOVIE_PARTY_SAFARI_OUTPUT:-$root/target/safari}"
mkdir -p "$base"
work="$(mktemp -d "$base/companion.XXXXXX")"
assets="$work/extension"
MOVIE_PARTY_COMPANION_OUT="$assets" bash "$root/scripts/package-chromium-companion.sh"
mkdir "$work/project"
xcrun safari-web-extension-converter "$assets" --project-location "$work/project" --app-name 'Movie Party' \
  --bundle-identifier app.movieparty.safari --macos-only --swift --copy-resources --no-prompt --no-open
project="$work/project/Movie Party"
python3 "$root/scripts/release/prepare-safari-project.py" "$root" "$project" "$assets"
echo "Prepared Xcode project: $project/Movie Party.xcodeproj"
[[ "$mode" == --prepare-only ]] && exit 0
xcodebuild -project "$project/Movie Party.xcodeproj" -scheme 'Movie Party' -configuration Release \
  -derivedDataPath "$work/DerivedData" DEVELOPMENT_TEAM="$DEVELOPMENT_TEAM" \
  CODE_SIGN_ENTITLEMENTS="$root/safari/MovieParty.entitlements" build
app="$work/DerivedData/Build/Products/Release/Movie Party.app"
extension="$app/Contents/PlugIns/Movie Party Extension.appex"
for bundle in "$app" "$extension"; do
  codesign --verify --strict "$bundle"
  actual="$(codesign -dv --verbose=4 "$bundle" 2>&1 | sed -n 's/^TeamIdentifier=//p')"
  [[ "$actual" == "$DEVELOPMENT_TEAM" ]] || fail 'Built product does not have the approved development team.'
done
echo "Built and checked both signed products. No installation or Safari settings changes: $app"
