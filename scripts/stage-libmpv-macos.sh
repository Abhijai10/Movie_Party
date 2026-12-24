#!/bin/bash
# One ordinary portable runtime stage; both pinned full-source builds and
# explicitly verified previous portable component caches use the same closure
# checks BEFORE Tauri seals its resources. Never trusts mere libmpv presence.
set -euo pipefail
REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
RUNTIME="$REPO_ROOT/src-tauri/mpv_runtime"
WORK="${MPV_BUILD_WORKSPACE:-/tmp/mpv-build-workspace}"
STAGE="$WORK/stage"
BREW_PREFIX="${MPV_BREW_PREFIX:-$(brew --prefix)}"
MODE=full
ARCHIVE=""
ARCHIVE_SHA=""
while [ "$#" -gt 0 ]; do
    case "$1" in
        --verify-only) MODE=verify; shift;;
        --replace) shift;;
        --verified-cache-archive) MODE=cache; ARCHIVE="$2"; shift 2;;
        --cache-sha256) ARCHIVE_SHA="$2"; shift 2;;
        *) echo "Unknown native staging option: $1" >&2; exit 1;;
    esac
done
verify() { node "$REPO_ROOT/scripts/release/verify-macos-native.mjs" "$1"; }
if [ "$MODE" = verify ]; then verify "$RUNTIME"; exit; fi
mkdir -p "$WORK"
LOCK="$WORK/.native-stage-lock"
if ! mkdir "$LOCK"; then echo "Another native staging operation is active" >&2; exit 1; fi
TMP="$(mktemp -d "$REPO_ROOT/src-tauri/.mpv-runtime-stage.XXXXXXXX")"
CANDIDATE="$TMP/mpv_runtime"
mkdir "$CANDIDATE"
BACKUP=""
cleanup() {
    if [ -n "$BACKUP" ] && [ ! -d "$RUNTIME" ]; then mv "$BACKUP" "$RUNTIME"; fi
    rm -rf "$TMP"
    rmdir "$LOCK"
}
trap cleanup EXIT
cp -R "$RUNTIME/licenses" "$CANDIDATE/"
FFMPEG=(libavcodec.62.dylib libavfilter.11.dylib libavformat.62.dylib libavutil.60.dylib libswresample.6.dylib libswscale.9.dylib)
BUNDLED=(libmpv.dylib libass.9.dylib "${FFMPEG[@]}" libplacebo.360.dylib libharfbuzz.0.dylib libfreetype.6.dylib libfribidi.0.dylib libpng16.16.dylib)
# All six FFmpeg components come from the ordinary fresh/pinned recipe;
# its receipt and loader closure are checked independently of the old cache.
test -s "$STAGE/.ffmpeg-recipe" || { echo "Missing ordinary pinned FFmpeg recipe receipt" >&2; exit 1; }
RECIPE="$(shasum -a 256 "$REPO_ROOT/scripts/build-libmpv-macos.sh" | awk '{print $1}')"
test "$(cat "$STAGE/.ffmpeg-recipe")" = "$RECIPE" || { echo "FFmpeg recipe receipt mismatch" >&2; exit 1; }
for lib in "${FFMPEG[@]}"; do cp -L "$STAGE/lib/$lib" "$CANDIDATE/$lib"; done

if [ "$MODE" = cache ]; then
    # An explicit owner-known immutable earlier portable archive may supply
    # the remaining seven unchanged native binaries; never copy an arbitrary
    # DLL/dylib or relabel the old app executable. Validate the fixed digest,
    # real original resource seal, and then the combined new loader closure.
    [[ "$ARCHIVE_SHA" =~ ^[0-9a-f]{64}$ ]] && test -f "$ARCHIVE" || { echo "Verified cache archive and known digest required" >&2; exit 1; }
    test "$(shasum -a 256 "$ARCHIVE" | awk '{print $1}')" = "$ARCHIVE_SHA" || { echo "Cache archive SHA mismatch" >&2; exit 1; }
    unzip -q "$ARCHIVE" -d "$TMP/cache"
    PRIOR="$TMP/cache/Movie Party.app"
    codesign --verify --deep --strict "$PRIOR"
    SOURCE="$PRIOR/Contents/Resources/mpv_runtime"
    for lib in libmpv.dylib libass.9.dylib libplacebo.360.dylib libharfbuzz.0.dylib libfreetype.6.dylib libfribidi.0.dylib libpng16.16.dylib; do
        test -f "$SOURCE/$lib" && test ! -L "$SOURCE/$lib"
        cp "$SOURCE/$lib" "$CANDIDATE/$lib"
    done
    echo "Verified earlier portable archive component cache sha=$ARCHIVE_SHA"
else
    cp -L "$STAGE/lib/libmpv.2.dylib" "$CANDIDATE/libmpv.dylib"
    for lib in libass.9.dylib libplacebo.360.dylib libharfbuzz.0.dylib; do cp -L "$STAGE/lib/$lib" "$CANDIDATE/$lib"; done
    # Declared build-machine libraries must become bundled sibling files,
    # never absolute Homebrew load paths in the portable artifact.
    cp -L "$BREW_PREFIX/opt/freetype/lib/libfreetype.6.dylib" "$CANDIDATE/"
    cp -L "$BREW_PREFIX/opt/fribidi/lib/libfribidi.0.dylib" "$CANDIDATE/"
    cp -L "$BREW_PREFIX/opt/libpng/lib/libpng16.16.dylib" "$CANDIDATE/"
fi

# Rewrite only known siblings. Any other non-system link is an explicit
# failure, not a hidden extra copied from the build machine.
for lib in "${BUNDLED[@]}"; do
    file="$CANDIDATE/$lib"; test -f "$file"
    chmod u+w "$file"
    install_name_tool -id "@loader_path/$lib" "$file"
    while IFS= read -r dep; do
        base="$(basename "$dep")"
        for sibling in "${BUNDLED[@]}"; do
            if [ "$base" = "$sibling" ] && [ "$dep" != "@loader_path/$sibling" ]; then
                install_name_tool -change "$dep" "@loader_path/$sibling" "$file"
            fi
        done
    done < <(otool -L "$file" | tail -n +2 | sed -E 's/^[[:space:]]*//;s/[[:space:]]+\(compatibility version.*$//')
    # Only system Swift or current loader runpaths are legitimate in the
    # sealed portable package. All non-system @rpath deps still fail below.
    while IFS= read -r rpath; do
        case "$rpath" in /usr/lib/swift|@loader_path) ;; *) install_name_tool -delete_rpath "$rpath" "$file";; esac
    done < <(otool -l "$file" | awk '/cmd LC_RPATH/{found=1;next} found && $1=="path"{sub(/^[[:space:]]*path /,"");sub(/ \(offset [0-9]+\)$/,"");print;found=0}')
    codesign --force --sign - "$file"
done
# macOS metadata/placeholders are never part of a sealed candidate; all
# committed real LGPL/license material is preserved byte for byte.
find "$CANDIDATE" -type f \( -name "._*" -o -name ".DS_Store" -o -name ".gitkeep" \) -delete
if [ -n "${MPV_NATIVE_REPORT:-}" ]; then
    verify "$CANDIDATE" | tee "$MPV_NATIVE_REPORT"
else
    verify "$CANDIDATE"
fi
BACKUP="$(mktemp -d "$WORK/native-runtime-before.XXXXXXXX")"
rmdir "$BACKUP"
mv "$RUNTIME" "$BACKUP"
mv "$CANDIDATE" "$RUNTIME"
verify "$RUNTIME" >/dev/null
echo "Portable native runtime staged before app seal; old runtime preserved at $BACKUP"
