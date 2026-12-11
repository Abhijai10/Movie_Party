# M15 — Advanced Media and Cinema Personalization

Status: **shipped behind measurement gates; nothing new is on by default.**
Original-quality playback remains the default and is unchanged.

## What was asked, and what was built

| Request | Delivered | Where |
| --- | --- | --- |
| Optional adaptive local-media quality | Per-source ladder (Original → strictly shorter rungs) and a policy that only drops a rung after 3 consecutive measured shortfall samples, climbs back after 8 healthy ones, and cools down between changes | `src-tauri/src/media/quality.rs` |
| Authorized transcoding | Plan only for a local file the host owns, at a tier below the source, under a revocable per-fingerprint/per-tier consent. Encoder backend reports unavailable rather than pretending | `src-tauri/src/media/transcode.rs` |
| Improved subtitle presentation | Clamped style mapped to libmpv properties; ASS keeps authored colour/outline/weight, bitmap is only moved; published chat-zone fraction | `src-tauri/src/playback/subtitles.rs` |
| Additional personalization | Device preferences (quality mode, subtitle style) persisted under a versioned key and clamped on load on both sides | `src/playback/personalization.ts`, `src-tauri/src/playback/commands.rs` |
| Supported picture-in-picture | Adapter-gated: native window, web document; never the YouTube iframe or a companion's tab. Needs a playing source, reports position, closes on route change and on pause | `src-tauri/src/playback/pip.rs` |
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

- **Encode cost, throughput and quality of a transcode.** This machine has no
  `ffmpeg`/`ffprobe` on PATH; libmpv ships only as `src-tauri/mpv_runtime/libmpv.dylib`
  and the app has no encoder wiring yet. Reproduce with:
  `ffmpeg -i input.mkv -vf scale=-2:720 -c:v h264_videotoolbox -b:v 3M out.mkv`
  once ffmpeg is installed. Until then `TranscodePlanner` refuses with
  `MP-TRANSCODE-004` (encoder unavailable) and the mode cannot be on by default.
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
| `MP-TRANSCODE-004` | no encoder backend can run this plan |
| `MP-SHARE-001` | the host has not consented to share this media |
| `MP-SHARE-002` | DRM-protected or unknown-protection media |
| `MP-SHARE-003` | source is not a local file |
| `MP-PIP-001` | this adapter cannot be moved into picture-in-picture |
| `MP-PIP-002` | PiP needs a loaded, playing source |
| `MP-PIP-003` | the room's route changed, so PiP was closed |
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

## Open items

- Wire an encoder backend so `MP-TRANSCODE-004` stops being the answer, then
  measure encode cost and record it against `ModeBudget::AuthorizedTranscode`.
- Measure two-device adaptive/shared playback (bandwidth, drift, CPU) on a real
  tailnet before any of those modes may default on.
- PiP for the native surface needs the floating-window call in
  `media/player/native_surface.rs`; the rules, gating and state are in place and
  tested, the window itself is not created yet.
