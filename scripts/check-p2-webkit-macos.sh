#!/usr/bin/env bash
# Test-only: compile a window owned by the disposable fixture, never the
# installed app or browser. Contents are a repo-owned in-memory MP4.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [[ "$(uname -s)" != Darwin ]]; then
  echo "P2 WKWebView fixture requires macOS." >&2
  exit 2
fi
tmp="$root/target/tmp/p2-webkit-fixture"
mkdir -p "$tmp"/{module-cache,tmp,rules}
export TMPDIR="$tmp/tmp" CLANG_MODULE_CACHE_PATH="$tmp/module-cache"
swiftc -parse-as-library -module-cache-path "$tmp/module-cache" \
  -framework AppKit -framework WebKit \
  "$root/tests/fixtures/web-cinema/WKWebViewFixture.swift" -o "$tmp/p2-owned-webkit"
python3 - "$tmp/p2-owned-webkit" "$root/src-tauri/tests/fixtures/movie_party_test_with_audio_320x240.mp4" "$tmp/rules" <<'PY'
import subprocess, sys
raise SystemExit(subprocess.run(sys.argv[1:], timeout=25, check=False).returncode)
PY
