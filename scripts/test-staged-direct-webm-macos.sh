#!/usr/bin/env bash
# Exercise the actual packaged Mac decode path; never substitute a system mpv
# for the expected release runtime, and fail if no fixture reported a result.
set -euo pipefail
cd "$(dirname "$0")/../src-tauri"
if [[ "$(uname -s)" != "Darwin" || ! -s "$PWD/mpv_runtime/libmpv.dylib" ]]; then
  echo "A staged macOS libmpv runtime is required to verify WebM playback." >&2
  exit 1
fi
export MOVIE_PARTY_LIBMPV_PATH="$PWD/mpv_runtime/libmpv.dylib"
# The optional developer A/B timer is not part of the ordinary test gate.
unset MP_MEASURE_DIRECT
log="../target/direct-webm-runtime.log"
mkdir -p "$(dirname "$log")"
# The path override is first in the decoder's lookup order, but can otherwise
# fall back. Prove that exact file loads before testing the decoder and room.
stage_log="../target/direct-webm-loadability.log"
cargo test --locked --lib media::player::mpv_backend::tests::bundled_runtime_is_loadable -- \
  --exact --test-threads=1 | tee "$stage_log"
grep -Eq '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$stage_log"
cargo test --locked --lib direct_webm_ -- --test-threads=1 | tee "$log"
grep -Eq '^test result: ok\. 3 passed; 0 failed; 0 ignored;' "$log"
for name in \
  direct_webm_uses_owned_decoder_with_measured_startup \
  direct_webm_party_independent_origins_ready_play_pause_seek_chat_call_and_rejoin; do
  if ! grep -Eq "^test .*::${name} \.\.\. ok$" "$log"; then
    echo "$name did not pass against the staged macOS runtime." >&2
    exit 1
  fi
done
