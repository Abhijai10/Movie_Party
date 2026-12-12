# M17A — Native Playback and Cinema Control Closure

Batch M17A, 2026-12-12. Branch `integration/m0a-baseline`.

Scope: close MP-055 (track selection and external subtitles), verify the M15
subtitle style reaches libmpv, make the chat overlay clear the subtitle band
the renderer actually draws into, expose real track state in the snapshot and
the packaged Alt+D diagnostics, and prove it on the real player.

## What changed

### Playback chain (UI → IPC → runtime → libmpv)

- `LocalPlayer::add_subtitle_file(path, select)` added to the trait, with a
  default refusal so a backend that cannot do it says so rather than
  pretending. `MpvPlayer` implements it with libmpv `sub-add`s and, when the
  user chose to select the file, an explicit `sid` write to the track that
  appeared — the choice does not depend on a flags argument being understood.
- `tracks::validate_external_subtitle` refuses a URL, a relative path, an
  unsupported extension, a directory, an empty file and anything over 16 MiB
  before libmpv sees it, each with its own `MP-MEDIA-011` message.
- IPC: `pick_subtitle_file` (native picker, filters to the accepted
  extensions) and `add_external_subtitle(path, select)`; the returned track
  list is read back from libmpv, so a file it refused or could not parse never
  appears as selectable.
- `TrackMenu` gains "Load subtitle file…" and surfaces the refusal text; the
  controls keep the existing 44 px target and focus ring.

### Snapshot and diagnostics

- `AppSnapshot.playerTracks` is now the authoritative active-track state
  (`Option<PlayerTracks>`, cleared with the player on leave/reset so a new
  room cannot inherit the old movie's tracks). Pinned by
  `leaving_a_party_forgets_the_previous_movies_track_state`.
- The advanced playback snapshot (Settings › Playback) dropped its claim on
  the previous media's subtitles when the room changes: `leave_party`,
  `create_local_party` and `join_party` now call
  `PlaybackAdvancedState::forget_media_tracks` (it kept saying "subtitles
  showing" for a movie that was gone). Pinned by
  `leaving_a_room_forgets_the_previous_medias_subtitle_claim`.
- Alt+D diagnostics (`DebugHud`) now shows Build (short SHA), Adapter,
  Player position, Buffer ahead, the active Audio and Subtitles track and the
  full subtitle inventory. No paths, URLs or credentials are added; the
  existing privacy assertion still passes.

### Overlay placement

- The chat bubble stack now reserves the band libass draws at the chosen
  `sub-pos` and `sub-scale` (`subtitleZoneFraction(active, scale, position)`,
  via `bubbleStackOffsetPx`), instead of a fixed 15 %. `CinemaView` reads the
  stored personalisation and passes it through. Hardcoded
  `subtitlesActive={false}` remains only on `LobbyView`, which has no player.

## Root cause found — the bundled runtime could not open any subtitle file

`scripts/build-libmpv-macos.sh` built FFmpeg with `--disable-everything` and a
video/audio allowlist. `strings libavformat.62.dylib` contained no `subrip`,
`ass` or `webvtt` component, and `sub-add` returned `MPV_ERROR_COMMAND` for
every external subtitle. External subtitle support was therefore impossible in
a packaged build regardless of app code.

Fix: the FFmpeg configure list now enables the subtitle demuxers
(`srt ass webvtt microdvd subviewer subviewer1 sami realtext stl vplayer mpl2
aqtitle jacosub lrc sup pjs vividas`) and decoders (`subrip ass webvtt text
microdvd subviewer subviewer1 jacosub pgssub dvdsub dvbsub xsub`). The app's
accepted extension list is the intersection of those demuxers and what libass
renders: `srt ass ssa vtt sub sup`. Logged as MP-077.

The local runtime was rebuilt with the same FFmpeg version and flags plus the
subtitle components, and the six `libav*`/`libsw*` dylibs were swapped in and
re-signed. The rebuilt runtime is local only (`src-tauri/mpv_runtime/` is
gitignored); a clean machine gets it by running the updated script.

## Verification (this machine, real bundled libmpv)

- `cargo test --test real_native_surface_e2e -- --test-threads=1` — 2 passed:
  the CALayer render/pause/seek test, and the production-player test which now
  asserts: `aid` round-trips; `sub-scale` 1.40 and the M15 style
  (`sub-pos` 88, `sub-scale` 1.75) are read back **from libmpv**; the committed
  SRT fixture appears in the track list and becomes `sid`; `sid=no` clears the
  selection and reports inactive; the file is selectable again; a missing file
  and an unknown property are refused.
- `cargo test --lib -- --test-threads=1` — 1177 passed, 0 failed, 5 ignored.
- `a_refused_chunk_write_leaves_the_cache_resumable` covers the disk-full
  path: a write that fails (read-only cache file, the portable stand-in for
  ENOSPC) must not claim the chunk, and the cache must resume and complete
  after the failure. Delayed/interrupted transfers, source replacement and
  cache integrity were already covered by
  `loopback_local_perfect_survives_reconnect_and_completes_transfer`,
  `detects_a_host_file_replaced_during_transfer` and the sparse-cache tests;
  large-file offsets by `reads_across_the_four_gibibyte_boundary`.
- `npx vitest run`, `npx tsc --noEmit`, `npx eslint . --max-warnings=0`,
  `npm run build` — see the batch summary in the chat; results reported there.

## Still open

- **Visual caption check.** The style is proven applied in libmpv, but nobody
  has watched the rendered glyphs at 390/1280 px for overlap with the chat
  stack. Needs a real movie in the cinema view.
- **Two devices with different subtitle files/languages per side.** Every
  selection is local by construction; a two-device run is still required to
  call it verified on hardware.
- **Packaged build.** The rebuilt runtime is local; a release build must run
  the updated `scripts/build-libmpv-macos.sh` on a clean machine (the script's
  SHA-256 pins are unchanged).
- **Windows.** None of this is exercised on Windows; the Windows runtime path
  uses the same script conventions and has no CI run in this batch.
- **Multi-track audio fixture.** No ffmpeg CLI is installed on this machine, so
  a second audio track could not be muxed into a fixture; audio selection is
  proven with the committed audio fixture's track plus the external subtitle
  as the multi-track case. Add a muxed fixture when a toolchain is available.
