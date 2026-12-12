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

- `cargo test --test real_native_surface_e2e -- --test-threads=1` — 2 passed
  at the time of this batch (4 now; the two added in the follow-up below):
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

- **Two devices with different subtitle files/languages per side.** Every
  selection is local by construction; a two-device run is still required to
  call it verified on hardware.
- **Packaged build.** The rebuilt runtime is local; a release build must run
  the updated `scripts/build-libmpv-macos.sh` on a clean machine (the script's
  SHA-256 pins are unchanged). The isolated clean build stops at libass until
  Homebrew `fribidi` is installed — see the follow-up below.
- **Windows.** None of this is exercised on Windows; the Windows runtime path
  uses the same script conventions and has no CI run in this batch.
- **Real PGS (`.sup`) files.** The demuxer and decoder are compiled in, but a
  synthetic stream was refused, so real PGS files stay unproven.

## Follow-up — what was physically checked after this batch (2026-12-12)

This section corrects two claims that were made from weaker evidence than they
needed, and records what the machine can and cannot prove.

### The window and the browser gate

- The packaged window **cannot be screenshotted from this agent process**: it
  has no macOS Screen Recording grant.
  `screencapture -x /tmp/shot.png` → `could not create image from display`;
  `screencapture -x -l <window-id> /tmp/shot.png`, with a real id from
  `CGWindowListCopyWindowInfo` (9 windows visible, including ML AI Code) →
  `could not create image from window`. A compiled CoreGraphics probe confirmed
  the list is readable while pixel capture is refused, so this is the TCC
  permission, not a missing display.
- The app itself runs. Isolated launch, installed app untouched:
  `HOME=/tmp/mp-m17a-profile "target/release/bundle/macos/Movie Party.app/Contents/MacOS/movie-party"`
  (adhoc-signed bundle from `target/release`, `/Applications/Movie Party.app`
  never replaced) stayed alive for the whole probe.
- **The contradictory visual result is resolved:** the browser check only ever
  reached the web-build gate (`src/main.tsx` renders "This preview is the web
  build…" when `__TAURI_INTERNALS__` is absent). A browser can never see the
  Tauri cinema surface or the packaged Alt+D panel, so no visual claim from that
  check was ever valid — and none is made now.

### Captions measured in pixels

New test
`real_native_surface_e2e::bundled_libmpv_draws_real_captions_clear_of_the_chat_band`
plays the committed fixtures through the production `MpvPlayer` (SW render API
into a real CALayer), pauses inside the caption window, then captures two
renders of the same frame — `sid` selected and `sid=no` — and diffs them. Only
the subtitle composite can differ, so the changed rows are the drawn band:

| style | caption band (fraction of picture height) | chat stack clears |
| --- | --- | --- |
| 1.0x at 100 % | 0.092 | 0.330 |
| 2.0x at 100 % | 0.183 | 0.480 |
| M15 1.75x at 60 % | 0.529 | 0.843 |

The same test asserts the band stays under `18 % + subtitleZoneFraction` at the
two supported window heights (600 px, the `tauri.conf.json` minimum, and a
1080 px 16:9 window), and that raising `sub-pos` to 60 % moves the drawn band up
by more than 0.10 — so `sub-pos` reaches the renderer, not just a property map.
`src/chat/bubbleQueue.test.ts` pins the same measured numbers against
`bubbleStackOffsetPx` at 600 px and 1080 px, so the UI half cannot drift from
the renderer half.

### Alt+D

Fields are covered by `src/app/App.test.tsx`: Build (short SHA), Adapter, Player
position, Buffer ahead, Audio, Subtitles, Sub tracks (now also Goodput), plus
the existing drift/RTT/clock rows. `DebugHud` renders every row it is given
(`rows.map`), and `AppShell.tsx` binds Alt+D (`altKey` + `d`, `preventDefault`,
persisted toggle, `?debug` still forces it on). Not visually checked in a
window: see the capture blocker above.

### Subtitle API docstrings vs measured behaviour

- `add_subtitle_file(path, false)` was documented as "cached demuxes the file
  without touching the current selection". Measured: the bundled libmpv selects
  the track it just added regardless of the flags. Fixed in
  `mpv_backend.rs` — the previous `sid` is written back by id on the
  `select = false` path — and pinned by the container test.
- `EXTERNAL_SUBTITLE_EXTENSIONS` claimed every entry is a container the bundled
  libmpv "can actually demux". Measured on the shipped runtime: `srt`, `ass`,
  `ssa`, `vtt` load, add one track each and keep the existing selection; a
  `.sub` holding SubViewer text loads; a **MicroDVD `.sub` is refused**
  (`MPV_ERROR_COMMAND`) even with its frame-rate header, its `.txt` twin and an
  explicit `sub-fps`. Docstring corrected; the MicroDVD refusal is pinned in the
  test as a recorded gap, so a runtime that starts accepting it fails the test
  and forces a docs update.

### Clean build of the runtime

Run in an isolated workspace (`/tmp/mp-clean-build`, same SHA-256-pinned sources
from `github.com`/`code.videolan.org`, staging never touched the repo):

- FFmpeg 8.1 and libplacebo built and installed into the fresh stage.
- The freshly built `libavformat`/`libavcodec` contain `subrip ass webvtt
  microdvd sup pgssub`, so the subtitle-enabled runtime comes from the committed
  configure flags, not from this machine's older runtime.
- The build then stops at libass:
  `configure: error: Package requirements (fribidi >= 0.19.1) were not met` /
  `Package 'fribidi' not found`. `/opt/homebrew/opt/fribidi/lib/pkgconfig` does
  not exist here and `brew install fribidi` is a system install this run did not
  perform. Unblock: `brew install fribidi`, then rerun
  `scripts/build-libmpv-macos.sh` (it resumes at the libass step).

All caption and track evidence above therefore ran against the local runtime in
`src-tauri/mpv_runtime` (rebuilt in this batch with the same flags).

### Two distinct audio tracks

No ffmpeg CLI exists here, but `afconvert`/`avconvert` and AVFoundation do. A
legal fixture was generated with those tools: two 3 s tones (440 Hz, 880 Hz)
encoded to AAC with `afconvert`, composed with the committed video track through
`AVAssetExportSession` in passthrough mode into a 3 s `.mov` (103 KB, 1 video +
2 AAC tracks).

- libmpv enumerates both: `audio = [id 1 aac, id 2 aac]` — verified.
- Switching could **not** be verified on it: libmpv reports `aid=no` and
  normalises `aid` writes back to `no` for AVFoundation-written `.mov` files,
  while the committed `.mp4` fixture still round-trips `aid` to `Some(1)` in the
  same suite. This machine also has no audio output device
  (`system_profiler SPAudioDataType` lists only a microphone), so no audio is
  decoded here at all. Root cause not established; recorded as a gap, not a
  claim.

### Counts, reconciled

| run (this follow-up, on the final tree) | result |
| --- | --- |
| `cargo test --lib -- --test-threads=1` | 1206 passed, 0 failed, 5 ignored |
| `cargo test --test real_native_surface_e2e -- --test-threads=1` | 4 passed, 0 failed |
| `npx vitest run` | 651 passed (650 before this follow-up) |

The 1177 quoted in the batch section was the count on the M17A tree, and an
earlier note's 1170 predates the M17B commits; neither describes the current
branch. 1206 is the number to quote.

