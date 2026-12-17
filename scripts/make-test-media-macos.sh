#!/bin/bash
# Regenerate the committed H.264 fixture the real_* playback tests decode.
#
#   ./scripts/make-test-media-macos.sh            # 3s fixture (the committed default)
#   ./scripts/make-test-media-macos.sh 6          # 6s fixture
#   ./scripts/make-test-media-macos.sh 3 /tmp/x.mp4
#
# Reproduces the committed fixture: 320x240, 30 fps / 90 frames for the
# 3-second default, video-only unless `--with-audio` is passed.
# `tests/fixture_properties.rs` pins the committed file and this script's frame
# rate together, so the two cannot drift apart again (MP-009).
#
# With `--with-audio` (any position after the script name) the output also gets
# a mono 440 Hz AAC track. The committed default stays video-only: the render
# tests depend on that fixture's duration and frame content, so regenerating it
# with audio would be a silent behaviour change for them.
#
#   ./scripts/make-test-media-macos.sh 3 \
#       src-tauri/tests/fixtures/movie_party_test_with_audio_320x240.mp4 --with-audio
#
# The generator's size/rate flags are forwarded too (`--width N`, `--height N`,
# `--fps N`, `--bitrate N`). The M28A rendition-switch regression needs a
# longer, at-least-480p clip supplied through `MP_RENDITION_SOURCE`:
#
#   ./scripts/make-test-media-macos.sh 12 <path>/source_640x480_12s.mp4 \
#       --width 640 --height 480 --with-audio
#
# The fixture is COMMITTED to the repository at
#   src-tauri/tests/fixtures/movie_party_test_320x240.mp4
# and must stay committed: the real_* tests require it, and before Batch 5 they
# silently passed whenever a /tmp copy was missing — which was the normal case
# on a clean checkout and in CI. See BATCH5_REPORT.md.
#
# Regeneration uses AVFoundation via scripts/make-test-media-macos.swift, so it
# needs no ffmpeg (ffmpeg is not a dependency of this repository). macOS only,
# which matches the tests: the macOS real_* tests are the ones that decode this
# file. The Windows test reads the same committed fixture.
#
# Every failure is LOUD (no stderr suppression), matching the convention in
# stage-libmpv-macos.sh.

set -euo pipefail

if [ "$(uname -s)" != "Darwin" ]; then
    echo "ERROR: this generator is macOS-only (AVFoundation)."
    echo "The committed fixture is in git, so you only need this to regenerate it."
    exit 1
fi

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SECONDS_TO_MAKE="${1:-3}"
OUT="${2:-$REPO_ROOT/src-tauri/tests/fixtures/movie_party_test_320x240.mp4}"
GENERATOR="$REPO_ROOT/scripts/make-test-media-macos.swift"

# Forward recognized flags from any position: `--with-audio` is boolean while
# `--width`, `--height`, `--fps` and `--bitrate` carry the next argument as
# their value. Collected rather than positional so `./script --with-audio`
# works too. The `${arr[@]+...}` form is required: under `set -u`, bash 3.2
# (macOS) errors expanding an empty array.
EXTRA_ARGS=()
WITH_AUDIO=0
PREV=""
for arg in "$@"; do
    case "$PREV" in
        --width|--height|--fps|--bitrate) EXTRA_ARGS+=("$arg") ;;
    esac
    case "$arg" in
        --with-audio)
            WITH_AUDIO=1
            EXTRA_ARGS+=("$arg")
            ;;
        --width|--height|--fps|--bitrate) EXTRA_ARGS+=("$arg") ;;
    esac
    PREV="$arg"
done

if [ ! -f "$GENERATOR" ]; then
    echo "ERROR: generator not found at $GENERATOR"
    exit 1
fi

if ! command -v swift >/dev/null 2>&1; then
    echo "ERROR: 'swift' not found. Install the Xcode command line tools:"
    echo "  xcode-select --install"
    exit 1
fi

mkdir -p "$(dirname "$OUT")"

echo "Generating a ${SECONDS_TO_MAKE}s fixture at $OUT"
swift "$GENERATOR" "$OUT" "$SECONDS_TO_MAKE" ${EXTRA_ARGS[@]+"${EXTRA_ARGS[@]}"}

# Structural sanity check: an ISO-MP4 with an H.264 (avc1) track. Deliberately
# not a duration check — the tests validate duration themselves, and the point
# here is to catch a truncated or empty write.
if [ ! -s "$OUT" ]; then
    echo "ERROR: $OUT is empty"
    exit 1
fi

# grep reads the file directly rather than `strings | grep -q`: under `set -o
# pipefail`, grep -q exiting on its first match closes the pipe early and makes
# `strings` die of SIGPIPE, failing the whole pipeline for larger clips.
for box in ftyp moov mdat avc1; do
    if ! LC_ALL=C grep -q -- "$box" "$OUT"; then
        echo "ERROR: $OUT has no '$box' box — not a usable H.264 MP4"
        exit 1
    fi
done

# With audio requested, assert the audio sample entry really is there. `mp4a`
# is the AAC sample entry in `stsd`; `soun` is the handler. Checking both means
# a file that silently ended up video-only cannot be mistaken for a success.
if [ "$WITH_AUDIO" = "1" ]; then
    for box in soun mp4a; do
        if ! LC_ALL=C grep -q -- "$box" "$OUT"; then
            echo "ERROR: --with-audio was requested but $OUT has no '$box' marker;"
            echo "       the audio track was not written."
            exit 1
        fi
    done
fi

echo "OK: $OUT ($(wc -c <"$OUT" | tr -d ' ') bytes)"
echo
echo "The real_* tests also require the bundled libmpv runtime, which is a"
echo "gitignored build artifact. If it is not staged, those tests FAIL loudly:"
echo "  ./scripts/stage-libmpv-macos.sh"
