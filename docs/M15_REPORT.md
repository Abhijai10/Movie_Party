# M15 — Advanced Media and Cinema Personalization

Status: **shipped behind measurement gates; nothing new is on by default.**
Original-quality playback remains the default and is unchanged.

## What was asked, and what was built

| Request | Delivered | Where |
| --- | --- | --- |
| Optional adaptive local-media quality | Per-source ladder (Original → strictly shorter rungs) and a policy that only drops a rung after 3 consecutive measured shortfall samples, climbs back after 8 healthy ones, and cools down between changes | `src-tauri/src/media/quality.rs` |
| Authorized transcoding | Plan only for a local file the host owns, at a tier below the source, under a revocable per-fingerprint/per-tier consent. Backend: the built-in AVFoundation encoder (`avconvert`) on macOS, with the exact argv built and tested; unsupported containers and platforms refuse with `MP-TRANSCODE-004` | `src-tauri/src/media/transcode.rs` |
| Improved subtitle presentation | Clamped style mapped to libmpv properties; ASS keeps authored colour/outline/weight, bitmap is only moved; published chat-zone fraction | `src-tauri/src/playback/subtitles.rs` |
| Additional personalization | Device preferences (quality mode, subtitle style) persisted under a versioned key and clamped on load on both sides | `src/playback/personalization.ts`, `src-tauri/src/playback/commands.rs` |
| Supported picture-in-picture | Adapter-gated: native window, web document; never the YouTube iframe or a companion's tab. Needs a playing source, reports position, closes on route change and on pause. On macOS the native surface is reparented into a real always-on-top window and restored when that window closes; other platforms refuse with `MP-PIP-004` | `src-tauri/src/playback/pip.rs`, `src-tauri/src/media/player/native_surface.rs` |
| Unprotected-media sharing | Local + unprotected only, explicit session consent, visible indicator, immediate revoke, audit trail kept | `src-tauri/src/media/sharing.rs` |
| Unified coordinator integration | `AdvancedPlayback` is the single dispatch point for quality, subtitles and PiP; every refusal carries a stable code | `src-tauri/src/playback/advanced.rs` |

Not reintroduced: no Provider Shared path. Nothing in this milestone captures a
provider page, a browser tab or a DRM-protected stream.

## Measured before / after

Measured on this machine (Apple silicon, macOS), 2026-12-11.

Command:

```
cd src-tauri && CARGO_HOME=/tmp/cargo-home-update cargo test --lib --offline \
  playback::measure -- --nocapture
```

Before M15 the modes did not exist, so "before" is the product default: original
quality, no subtitle styling, no PiP, no sharing. "After" is the cost the new
code adds to the existing path when a mode is off, and the cost of each
decision when a mode is on.

| Path | p95 | mean | max | samples | Budget | Result |
| --- | --- | --- | --- | --- | --- | --- |
| Adaptive quality decision | 0 µs (below 1 µs resolution) | 0.01 µs | 84 µs | 20 000 | 2 ms | pass |
| Subtitle style → libmpv properties | 2 µs | 1.38 µs | 1 202 µs | 20 000 | 2 ms | pass |
| Picture-in-picture capability check | 0 µs (below 1 µs resolution) | 0.04 µs | 334 µs | 20 000 | 16 ms | pass |

The budgets are enforced by `playback::measure` tests, so a regression that
makes any of these paths slower than its budget fails the suite rather than a
document.

### Not measured, and why

- **Encode cost, throughput and quality of a transcode.** The backend is now
  the built-in `avconvert` (verified live on the committed fixture; see the
  follow-up verification), but a full encode of a real film with its cost
  measured against `ModeBudget::AuthorizedTranscode` has not run yet, so the
  mode stays off by default. Containers `avconvert` cannot open (mkv and
  friends) still refuse with `MP-TRANSCODE-004`.
- **Stream bandwidth and end-to-end sync drift of adaptive/shared playback.**
  Needs two devices on the tailnet plus a real film; the measurement harness
  only reports what it measured, so these modes stay opt-in.
- **Bandwidth saved by a downshift.** The ladder bitrates are planning
  estimates, never used to trigger a downshift; decisions use measured goodput,
  decode CPU, dropped frames and buffer depth.

## Defaults (decided here)

- Quality mode default: **original**. `QualityMode::default()` is `Original`,
  and `ModeGate` starts closed for all four advanced modes.
- Adaptive quality, transcoding, PiP and sharing are **opt-in** until
  `ModeGate::may_enable_by_default` has evidence inside the budget for that
  mode on that device. Absence of evidence is a "no".
- The Settings panel says so in the control itself: "Adaptive (off until
  measured)".

## Refusal codes

| Code | Meaning |
| --- | --- |
| `MP-TRANSCODE-001` | no revocable consent covers this media and tier |
| `MP-TRANSCODE-002` | source is not a local file the host owns |
| `MP-TRANSCODE-003` | requested tier is at or above the source |
| `MP-TRANSCODE-004` | no encoder on this host can open this container |
| `MP-SHARE-001` | the host has not consented to share this media |
| `MP-SHARE-002` | DRM-protected or unknown-protection media |
| `MP-SHARE-003` | source is not a local file |
| `MP-PIP-001` | this adapter cannot be moved into picture-in-picture |
| `MP-PIP-002` | PiP needs a loaded, playing source |
| `MP-PIP-003` | the room's route changed, so PiP was closed |
| `MP-PIP-004` | the picture-in-picture window could not open |
| `MP-SUB-001` | this adapter does not expose subtitle styling |
| `MP-QUALITY-001` | adaptive quality has no measured evidence inside its budget |

## Verification (run for this milestone)

- `cargo test --lib --offline -- --test-threads=1` → **1149 passed, 0 failed, 5 ignored**.
- `npx vitest run --reporter=dot` → **635 passed** (630 before this milestone; the panel adds 5 wiring tests in `src/views/settingsMetadata.test.ts`).
- `npx tsc --noEmit` → clean; `npx eslint . --max-warnings=0` → clean; `npm run build` → ok.
- Browser check of `src/test-ui/playback-personalization.html` at 390 / 768 / 1440:
  no horizontal overflow, no clipped text, no overlap, no low contrast, no
  console errors. The controls were driven for real: share → indicator →
  stop, and run-measurement → p95 lines.

## Follow-up verification (2026-12-12, HEAD at commit time: `82d0ca6`)

Conflicting final-verification claims resolved by rerunning everything on the
clean tree:

- `npx tsc --noEmit`, `npx eslint . --max-warnings=0`, `npx vitest run` → all clean (635 passed).
- Personalization panel browser check at 390 / 768 / 1440 → `passed`, no
  overflow, clipped text, overlap, contrast or console errors at any width.

Gaps closed this follow-up:

- **Native PiP window** (`native_surface.rs`, `pip.rs`, `playback/commands.rs`):
  entering native PiP now reparents the attached mpv layer into a real
  always-on-top window; closing it (command, pause, route change, or the user
  closing the window) restores the view under the transparent webview at its
  saved frame. If the window cannot open, the PiP claim is rolled back and
  refused with the new `MP-PIP-004` instead of showing an active PiP with no
  window behind it. `tauri` gains its own `unstable` feature (no new
  dependency); Windows still refuses with `MP-PIP-004` rather than pretending.
- **Supported encoder path** (`transcode.rs`): the backend is now macOS's
  built-in AVFoundation encoder `avconvert`, with the exact argv built and
  unit-tested per tier. Live evidence on this machine: `avconvert --preset
  Preset640x480 --source tests/fixtures/movie_party_test_320x240.mp4 …`
  exited 0 and produced a 53 239-byte MP4. Containers it cannot open (mkv and
  friends) and non-macOS hosts refuse with `MP-TRANSCODE-004`. No tool was
  installed, no protection touched, original quality still never re-encoded.

Suite after the follow-up: `cargo test --lib --offline -- --test-threads=1` →
**1154 passed, 0 failed, 5 ignored**; `cargo +1.98.0 fmt`/`clippy -D warnings`
clean; frontend unchanged and green.

## M20B — advanced operations execute against the authoritative runtime

The M15 follow-up left several commands that changed a local snapshot: the
transcoder was a planner, quality tiers never touched a rendition, subtitle
styles were stored but not verified, share candidates were typed by the user,
and PiP state could be reported without a window. M20B removes every one of
those shortcuts.

- **Trusted context.** `AppRuntime::advanced_context()` builds
  `is_host`, `adapter`, `lifecycle`, `playing`, room id, `session_generation`,
  media id/fingerprint/size/path, `source_height`, `provider_backed` and
  `transfer_active` from runtime state. No advanced command takes a role, a
  playing flag, an adapter, a height or a fingerprint from the frontend.
- **Encoder job** (`media/encode.rs`). `EncodeRun::start` refuses when the
  output is the source, the quick fingerprint changed, or the target would
  upscale; it checks free space (`statvfs`, bytes not blocks), spawns
  `avconvert` with piped streams, parses `--progress`, honours cancel and
  deadline, kills and removes partial output, then opens the result with the
  bundled libmpv (real surface-attached decode) and rejects empty, undecodable
  or shorter-than-source output. `TMPDIR` is left to the caller/production
  environment; the test process points it at the build tree because the XPC
  encoder cannot write into the harness temp directory here.
- **Quality switches** (`AppRuntime::prepare_rendition` / `apply_rendition`).
  Host-only, provider-backed media refused, requires a measured source height,
  refuses while guests are attached (`MP-QUALITY-007`), needs live consent,
  builds the rendition under the media cache, swaps the served handle, reopens
  the host player and seeks back to the sampled position; any failure restores
  the original at the same position and deletes the rendition.
- **Adaptive quality** now needs **real samples**. `ModeGate` microbenchmarks
  alone are refused with `MP-QUALITY-004`; the runtime feeds
  `QualitySample`s (delivered bitrate, measured goodput, buffer depth, process
  CPU as decode load, cumulative-to-delta dropped frames, drift) and a new film
  resets the count to zero.
- **Subtitles** are applied on the native player and read back
  (`note_subtitle_selection_with_readback`); the snapshot carries the effective
  property values, and unsupported formats stay `MP-SUB-001`.
- **PiP** is reported from `app.webview_window("pip")`; the command refuses on
  a non-native adapter (`Unsupported`) and `sync_pip_window` follows the real
  window close.
- **Sharing** binds consent to media id + `session_generation`: grants carry
  `roomId`, `sessionGeneration` and `revoked`; revocation marks history and
  `resume` refuses a revoked or older-room grant (`MP-SHARE-005`), so stale
  grants cannot be reused. The panel's indicator distinguishes
  `transfer_active` (guests pulling now) from a granted-but-idle share, and
  candidates come from the runtime's loaded media, not a typed name.

Defects found and fixed while closing this: quota compared filesystem blocks
to bytes (every encode refused); `probe_media` never attached a surface, so
validation always saw 0p; `SharePolicy::resume` ignored the revoked flag, so a
revoked grant could be re-activated; adaptive could open on microbenchmarks
alone.

Evidence on this machine: the supervised encode runs against
`tests/fixtures/movie_party_test_with_audio_320x240.mp4` with
`PresetPassthrough` (no preset scale is smaller than 240p, so passthrough is
the only non-upscaling encode): exit 0, progress to 100 %, output validated by
the bundled decoder, audio preserved, original untouched. Rendition switching
while guests are attached is **refused**, not implemented.

## Open items

- Run a real movie through the `avconvert` path end to end and measure encode
  cost against `ModeBudget::AuthorizedTranscode` before any transcode tier may
  default on (the argument builder and the refusal path are tested; the
  long-running job and its measurement are not).
- Exercise the new PiP window by hand in the running app (window opens, movie
  continues, closing it restores the cinema view) and only then consider
  turning the mode on by default.
- Measure two-device adaptive/shared playback (bandwidth, drift, CPU) on a real
  tailnet before any of those modes may default on.
- Windows native-surface PiP stays refused (`MP-PIP-004`); wire a floating
  window there or keep the refusal, but do not advertise it.
