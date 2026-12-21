#!/usr/bin/env bash
# Package unpacked extension files on the checkout volume. Never install them.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source_dir="$root/extension"
out="${MOVIE_PARTY_COMPANION_OUT:-$root/target/companion/chromium}"
mkdir -p "$out/core"
for file in manifest.json background.js popup.html popup.js; do
  install -m 0644 "$source_dir/$file" "$out/$file"
done
for file in auth companion discovery media permissions protocol session; do
  install -m 0644 "$source_dir/core/$file.js" "$out/core/$file.js"
done
printf 'Unpacked Chrome/Edge companion (not installed): %s\n' "$out"
