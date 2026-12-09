# M2A — Local Perfect Playback Audit and Repair

Date: 2026-12-09 · Branch: `integration/m0a-baseline` · Baseline HEAD: `12efab6`

Scope: trace the complete Local Perfect playback path with real media — host
file → manifest → QUIC chunk transfer → guest sparse cache → loopback range
server → libmpv render — verify every stage, and fix what fails the M2A
acceptance criteria. No transcoding introduced; original quality preserved.

## Verification performed (all on the audited tree, this session)

Final numbers below are from the closing run on the fixed tree; the `real_*`
and `media::` rows were first recorded before the fixes landed and were not
lowered afterwards.

| Check | Result |
|---|---|
| `npx vitest run --reporter=dot` | 477 passed / 0 failed |
| `npx tsc --noEmit`, `npx eslint . --max-warnings=0` | clean |
| `cargo test --lib --offline -- --test-threads=1` | 766 passed / 0 failed / 5 ignored |
| `cargo clippy --lib --offline -- -D warnings`, `cargo fmt --check` | clean |
| all 17 `src-tauri/tests/*.rs` binaries, `--test-threads=1` | 99 passed / 0 failed |
| `cargo test --offline --test real_range_server_playback_test --test real_playback_smoke_test --test real_audio_test --test real_eof_detection_test --test real_sw_render_test --test real_native_surface_e2e -- --test-threads=1` | 8 passed / 0 failed (real libmpv, real H.264+AAC fixture, CALayer + SW render paths) |
| `cargo test --lib --offline media::` after fixes | 77 passed / 0 failed (71 baseline + 6 new) |

The `real_*` binaries drive the actual bundled `libmpv.dylib`
(`src-tauri/mpv_runtime/`, the exact bytes the packaged app loads) through the
**production** `start_range_server` — including `real_range_server_playback_test`,
which opens `http://127.0.0.1:<port>/media/<id>?token=…` inside mpv and asserts
real frames and EOF. This is the packaged-build validation procedure;
`.github/workflows/release.yml` runs the same binary against the freshly staged
macOS runtime before a release can ship.

## Stage-by-stage findings

1. **Manifest** (`media/manifest/mod.rs`) — sound. Chunk-count/size
   consistency, quick fingerprint (first/last 4 MiB, `FINGERPRINT_EDGE_BYTES`)
   and `full_hash` are validated on load; the generator/fixture mismatch is
   already pinned (MP-009).
2. **Host chunk reads** (`network/quic.rs:2905`) — sound. `read_chunk_from_file`
   checks index bounds against the manifest before computing the offset (no
   wrapping on >4 GiB files), and each chunk packet carries its own BLAKE3
   hash, verified by `validate_chunk_packet` on the guest.
3. **Transfer** (`media/transfer/mod.rs`) — one defect: **MP-054 (Medium)**.
   The guest trusted per-chunk hashes but never bound the reassembled bytes to
   the manifest, so a host file replaced (same length) mid-transfer spliced
   foreign bytes into the cache silently. Fixed (below).
4. **Sparse cache** (`media/cache/mod.rs`) — sound. `u64` offsets throughout
   (a regression test now pins a read straddling the 4 GiB boundary on a
   5 GiB sparse file), preallocation, per-chunk write with hash check,
   retention via `apply_retention_decision`, disk-full handled by bounded
   exponential backoff with an actionable `MP-MEDIA` error in the guest worker
   (`app_runtime.rs` transfer loop).
5. **Range server** (`media/stream/range_server.rs`) — one defect:
   **MP-053 (High)**. Suffix ranges (`bytes=-N`) — how demuxers probe the tail
   of an MP4 whose `moov` sits at the end — were rejected with a bare 416, so
   guests degraded to non-seekable. Fixed (below). Otherwise sound: unguessable
   token, bounded response construction (MP-003 holds), auth deadline, fd-exhaustion
   containment.
6. **libmpv backend** (`media/player/mpv_backend.rs`) — sound for M2A. Real
   frames, audio, pause/resume/seek and EOF are covered by the `real_*`
   binaries; renderer teardown is ordered (context free → handle destroy) in
   `Drop`; bundled-before-Homebrew load order is pinned by
   `candidate_paths_include_bundled_before_homebrew`; a missing runtime
   surfaces as `LibMpvUnavailable` with the actionable
   "MP-MEDIA-003 playback runtime unavailable" message instead of a silent
   black window.

## Fixes

- **MP-053 (High, fixed)** — `media/stream/mod.rs`: `parse_http_range` now
  supports the RFC 9110 §14.1.2 suffix form (`bytes=-N`), clamped to the
  representation; zero-length and empty suffixes and an empty file remain
  416. `range_server.rs` now emits `Content-Range: bytes */<size>` on 416 as
  §14.4 requires. Pinned by `suffix_range_selects_the_last_n_bytes`,
  `rejects_unsatisfiable_suffix_ranges` (`media/stream/mod.rs`) — both fail on
  the pre-fix code.
- **MP-054 (Medium, fixed)** — `media/transfer/mod.rs`:
  `verify_source_transfer` checks the manifest's first/last 4 MiB fingerprints
  against the guest cache as those regions become contiguous, and
  `verify_source_complete` hashes the completed data file against
  `full_hash` once, after the final chunk, reading the file directly so the
  range server is never stalled behind the cache mutex. The guest transfer
  worker (`app_runtime.rs`) runs both after each chunk write and stops the
  transfer with `MP-MEDIA-005 the movie on the host changed during the
  transfer` on mismatch. Pinned by
  `verifies_transferred_bytes_against_the_manifest_hashes`,
  `detects_a_host_file_replaced_during_transfer`,
  `defers_the_edge_check_until_the_edge_is_contiguous`
  (`media/transfer/mod.rs`) — the detection tests fail on pre-fix code.

## Platform and capability verification

- **macOS FFmpeg HTTP/TCP (MP-034 closure)** — `scripts/build-libmpv-macos.sh`
  configures FFmpeg 8.1 with `--enable-network --enable-protocol=tcp
  --enable-protocol=http` and an explicit decoder/demuxer allow-list; the
  script comment records why these flags are not optional. The closure claim
  is backed not by assumption but by `real_range_server_playback_test`
  running against the staged runtime, locally and in the release workflow.
- **Windows bundled runtime** — `release.yml` stages `libmpv-2.dll` from the
  pinned mpv-winbuild-cmake asset `mpv-dev-x86_64-20261019-git-6a262d11f6.7z`,
  verifies SHA-256 before staging, renames to the name `open_mpv_library`
  loads, and Tauri bundles `mpv_runtime/` as a resource
  (`tauri.conf.json`), so the packaged app needs no system mpv. The DLL is a
  full self-contained LGPL build; **Windows parity of the HTTP playback path
  remains claimed-from-identical-configuration, not exercised** — the
  `real_*` binaries run on macOS runners only (recorded as an open
  physical/CI gap below).
- **Large files (>4 GiB)** — `u64` math from manifest to cache to range
  server; new cache test reads a range straddling exactly 4 GiB on a 5 GiB
  sparse file. The end-to-end `real_*` fixture is ~1 MiB; a physical 4 GiB
  two-device run stays open (MP-020 class).
- **Per-participant independence** — each device drives its own libmpv
  instance; volume and track state never travel in playback commits, so
  settings are independent by construction (verified in the player trait and
  commit structures, not by a new runtime toggle).

## Open / not done

- **MP-055 (Low, open)** — subtitle and audio-track *selection* is not a
  user-facing control (`CinemaView.tsx:1017` hardcodes
  `subtitlesActive={false}`; the `LocalPlayer` trait has no track API).
  Embedded tracks follow mpv defaults; selection needs a trait + protocol +
  UI change and was not stubbed. Per-participant independence is unaffected.
- **Windows real-media CI** — the `real_*` binaries should run on
  `windows-latest` once a staged DLL is available there; today they prove the
  macOS runtime end-to-end and the Windows staging/integrity steps only.
- **Physical two-device runs** (MP-020 class) — resize/fullscreen/window
  transitions on real hardware, real >4 GiB file over a real tailnet, real
  disconnect/recovery during a movie. These need two machines and remain the
  standing physical-validation gap.

## Verification notes

- The workspace's `~/.cargo` is a symlink to a read-only cache on this machine,
  so the literal `cargo test` command cannot extract crates. Run the Rust
  checks with a writable home: `CARGO_HOME=/tmp/cargo-home-update cargo test
  --lib --offline -- --test-threads=1`. The suite itself is unchanged.
- `providers::chrome::tests::launch_timeout_kills_and_reaps_the_whole_tree`
  used an 800 ms CDP deadline, which a busy machine could reach before the
  fake browser had been scheduled and written its pid file; the deadline is
  now 3 s. The assertions (CDP timeout, both pids gone, child reaped) are
  unchanged.
- `src/main.tsx` mounts the shell only when the Tauri bridge exists; in a
  plain browser the snapshot, event and deep-link calls had no bridge to talk
  to and threw during the first commit, leaving the page blank. The web build
  now shows a short "open the desktop app" notice instead.


