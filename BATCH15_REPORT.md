# BATCH 15 — M16–M20: Playback track selection, attribution, fixture parity, gates

**Date:** 2026-12-12 (IST)
**Branch:** `integration/m0a-baseline`
**Initial commit:** `5d75501baf6828acfc437c27af9612d72a3a8136` (audited remote baseline)
**Final commit:** the commit that adds this report (`git log -1` on the branch)

---

## 1. Requirements addressed

| Item | Requirement | Status |
|---|---|---|
| MP-055 | Audio and subtitle track selection must be a user-facing control, not a hardcoded `subtitlesActive={false}` | **FIXED (M16)** |
| MP-067 (new) | Subtitle style changes must reach the picture | **FIXED (M16)** |
| MP-066 | TMDB's required attribution must appear in the app, not only the README | **FIXED (M17)** |
| MP-006 | A batch report linked a `file:///Volumes/...` path that exists on one machine only | **FIXED (M17)** |
| MP-009 | The test-media generator must reproduce the fixture of record | **FIXED (M18)** |
| MP-011 | `reportPlayback` has no UI control | **OPEN — owner product/privacy decision, deliberately not invented** |

## 2. Confirmed defects and root causes

- **MP-055.** `CinemaView.tsx` passed `subtitlesActive={false}` and there was no
  IPC path to enumerate or select embedded tracks. `LocalPlayer` had no track
  API at all, so even the runtime could not answer what a file contains.
  Root cause: the capability was never wired past the snapshot.
- **MP-067.** `set_playback_subtitle_style` merged the requested style into the
  advanced-playback snapshot and `AdvancedPlayback` built the libmpv property
  list, but nothing handed that list to the live player. Every change was
  acknowledged and the picture never moved. Root cause: a build-only adapter
  method with no runtime consumer.
- **MP-066.** Attribution existed only in the README.
- **MP-006.** Absolute volume path in a report (not a code defect).
- **MP-009.** The generator wrote 15 fps while the committed fixture is 30 fps,
  so regenerating the fixture changed every timestamp-based assertion.

## 3. Production call paths changed

- `src-tauri/src/media/player/tracks.rs` (new): pure `assemble_tracks` over raw
  row data, `TrackKind`, `PlayerTracks`, selection-property mapping.
- `src-tauri/src/media/player/mod.rs`: `LocalPlayer::tracks` and
  `set_properties`, defaulting to `PresentationUnsupported`.
- `src-tauri/src/media/player/mpv_backend.rs`: real `mpv_get_string` /
  `mpv_set_string` over the bundled runtime, reading `track-list/N/*` and
  resolving selection from `current-tracks/{audio,sub}/id` (the row `selected`
  flag stays false until playback runs — established by probing the runtime).
- `src-tauri/src/playback/{adapter,advanced,commands}.rs`, `app_runtime.rs`,
  `lib.rs`: `playback_tracks`, `select_playback_track`,
  `note_subtitle_selection`, `subtitle_format`; `set_playback_subtitle_style`
  now applies properties to the running player; `PresentationUnsupported` maps
  to `FAILURE_PLAYBACK`.
- Frontend: `src/backend/appRuntime.ts` typed client; new
  `src/components/mp/TrackMenu.tsx`; `src/views/CinemaView.tsx` renders the menu,
  derives `subtitlesActive` from the authoritative selection, and applies the
  stored subtitle style once on first `PLAYING`.
- `src/components/mp/MovieCarouselHero.tsx`, `src/views/WatchlistView.tsx`,
  `src/styles.css`: in-app attribution.
- `scripts/make-test-media-macos.{swift,sh}`: 30 fps.

## 4. Regression tests and evidence

- `real_native_surface_e2e::bundled_libmpv_reports_and_switches_real_tracks_through_production_player`
  — runs the production player against the committed `libmpv.dylib` and the
  audio fixture: reports one audio track (codec `aac`), `aid=no` clears,
  `aid=<id>` restores, `sub-scale` accepted, unknown property refused.
- Nine track-assembly unit tests in `tracks.rs`.
- Six source-contract tests in `src/views/cinemaEndState.test.ts` pin the
  `subtitlesActive` wiring and the one-shot style application.
- Three source-contract tests in `src/views/watchlistContracts.test.ts` for the
  attribution copy.
- `companion-host/tests/entry_point.rs` drives the built host binary over its
  own pipe: an unknown kind comes back as a `MalformedFrame` refusal, never
  forwarded, and closing stdin exits cleanly.
- `fixture_properties::the_generator_declares_the_frame_rate_of_the_committed_fixture`
  — red at 15 fps, green at 30; compares the generator's `fps` constant with
  frames/duration of the committed MP4.

## 5. Actual behaviour verified

- **VERIFIED WITH REAL SINGLE-MACHINE COMPONENTS:** track enumeration and
  switching through the real bundled libmpv; subtitle-style properties accepted
  by the real runtime; the sound of one honest refusal for an unknown property.
- **AUTOMATED-ONLY:** the cinema UI's rendering of the track menu (browser
  checks at 390 px and 1280 px for ready/error/empty, no overflow, clipping or
  contrast failures), the attribution copy, the fixture-parity test.
- **NOT VERIFIED:** two devices selecting different audio/subtitle tracks for
  the same film; audible output inside this sandbox (libmpv disables audio when
  no output device can be opened — an environment limit, not a defect).

## 6. Gates (run on this final tree)

| Gate | Command | Result |
|---|---|---|
| rustfmt | `cargo +1.98.0 fmt --all -- --check` | exit 0 |
| Clippy | `cargo +1.98.0 clippy --all-targets --all-features --offline -- -D warnings` | exit 0 |
| Rust suite (serialized) | `CARGO_HOME=/tmp/cargo-home-update cargo +1.98.0 test --offline -- --test-threads=1` | exit 0 — lib 1163 passed, 5 ignored; 17 integration binaries 101 passed, 0 failed; 2 platform-gated binaries 0 tests |
| TypeScript | `npx tsc --noEmit` | exit 0 |
| ESLint | `npx eslint . --max-warnings=0` | exit 0 |
| Frontend tests | `npx vitest run` | 54 files, 644 tests passed |
| Production build | `npm run build` | succeeded (756.79 kB JS, 141.34 kB CSS; chunk-size warning only) |
| Extension tests | `npx vitest run extension/` | passed (extension tests are vitest, not `node --test`) |
| companion-host | `cargo test` | 1 passed, 0 failed (entry-point pipe test) |

`pnpm` could not be installed in this environment; no gate needed it.

## 7. Remaining blockers and unsupported cases

- **MP-011** — telemetry consent control: needs the owner's product decision;
  no UI was invented.
- **Two-device track independence** — needs two machines on one tailnet.
- **MP-013/020/021/022/014** — provider sign-off, physical two-device matrix,
  notarization: unchanged, still owner-side.
- Playback audio inside the sandbox is not exercisable.

## 8. Git

Commits (non-force push to `origin/integration/m0a-baseline`):

- `70b05df` feat(m16): enumerate and select real libmpv tracks, and make
  subtitle style reach the picture
- `8bee2dd` fix(m17): use TMDB's required attribution wherever its data shows
- `3a62526` fix(m18): make the test-media generator reproduce the committed
  fixture (MP-009)
- `c6848f5` style(m16-m18): apply the pinned rustfmt
- `f28f47c` docs(m19): close MP-055, MP-006, MP-009, MP-066 and log MP-067
- this report (M20)

## 9. Verdict

**CONDITIONAL GO** for M21: the four closure items are fixed and pinned by
tests that exercise the real runtime or the production wiring, all repository
gates are green, and nothing was reported as working without evidence. The
conditions are the owner-side items above (MP-011 decision, two-device run).
