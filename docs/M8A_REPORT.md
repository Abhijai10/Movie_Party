# M8A — Reliable Voice and Video Calls over the Existing Network

Date: 2026-12-10
Branch: `integration/m0a-baseline`
Baseline before this milestone: vitest 539 passed; Rust lib 880 tests (875 passed, 5 ignored).
After: vitest 550 passed / 0 failed; Rust lib 885 tests (880 passed, 5 ignored, 0 failed).

## What was already true (audited, not rebuilt)

The call stack was in better shape than the milestone assumed. Reusing it was the
point — a second call path would be a second authority.

- One `RTCPeerConnection` per device; signalling over the existing QUIC room channel
  with a ledger that rejects duplicates and stale sessions (`src/call/callSession.ts`,
  `CallSignalLedger` in `src-tauri/src/call/mod.rs`).
- Non-trickle ICE, `iceServers: []`, `bundlePolicy: "max-bundle"`.
- Reconnect with a real ICE restart (`publishOffer({ iceRestart: true })`), serialized
  remote-signal application, bounded retries, no stacked connections (F30).
- Camera ladder C/B/A with sender caps and a goodput-driven recommendation
  (`recommend_camera_state` in `app_runtime.rs`), applied through `setParameters` —
  no renegotiation, movie keeps playing.
- Camera off already released the device (F29); camera on re-acquired and swapped via
  `replaceTrack`.
- Movie transfer has its own priority queue (`ChunkPriority::Critical`), so the call
  path was never a throughput competitor: WebRTC traffic is not scheduled by the movie
  transfer worker at all, and the ladder degrades the camera before the film suffers.

## What M8A changed

### 1. A muted microphone now really stops capturing

`track.enabled = false` mutes the room but leaves the capture device open — the OS
microphone indicator stays lit while the UI says "muted". The microphone toggle now
mirrors the camera control exactly: off stops the track and detaches it from the sender
(the m-line survives, so no renegotiation), on re-acquires the chosen device and swaps
it through the same sender. `src/call/callSession.ts`, `microphoneToggleAction`.

### 2. Device selection, and devices that outlive their hardware

- `src/call/mediaDevices.ts` owns the choice: persisted locally (never synced — two
  devices in a room have different hardware), resolved against the live inventory
  before acquisition, and applied as `exact` constraints so the picker's promise is
  real.
- A stored `deviceId` whose device is gone falls back to the system default and says so
  (`mediaDeviceFallback`), instead of failing the call with `OverconstrainedError`.
- A picker change is announced (`mp:call-devices-changed`) and the live call swaps the
  device through its existing sender; `devicechange` (plug/unplug) reconciles the
  stored choice.
- Settings › Call now shows real camera/microphone selectors.

### 3. Permission revocation is reported, not hidden

Every local track is watched for an `ended` that this session did not cause. That is a
revoked permission or an unplugged device, not a mute: the view flips that kind off in
the snapshot (so participant state stops claiming media) and shows a plain notice.
Tracks the session stops itself are excluded, so a normal toggle never reports loss.

### 4. ICE path is observable

`summarizeIcePath` reads the realized candidate pair (Chrome and Safari/Firefox shapes)
and reports candidate type, protocol, RTT, packets sent and whether the local address
is a Tailscale interface. This turns "the empty `iceServers` config works" into a
measurement. See ADR-0007 for why no STUN/TURN was added.

### 5. Movie-volume ducking during conversation

New `src-tauri/src/call/ducking.rs`: duck only while a call is connected **and** the
microphone is capturing; factor 1/4 (-12 dB); volume always clamped to 0..=1. The
listener's own volume is kept apart from the applied value, so a duck never overwrites
the choice and ending the call/muting restores it exactly. Applied only where the
adapter has an independent movie volume (native libmpv); other sources report
`ducking.supported = false` rather than a toggle that does nothing. Never enters
`playback::contract`, so it cannot move another participant's volume or affect host
authority. Command `set_call_ducking`, toggle in Settings › Call.

### 6. The overlay stops reserving a hole it does not use

Voice-only calls have no stage, so the card collapses to a 68 px bar instead of a
190 px 16:9 card over the film. A card the user has resized keeps its height; only a
card still at the default follows the mode change (`defaultCallTileHeight`,
`withModeDefaultHeight`).

## Honest limitations

- **No public STUN/TURN, by design.** Calls work between devices that can reach each
  other on the tailnet. Outside Tailscale the app does not claim connectivity. If real
  two-device testing ever shows direct tailnet pairs failing, ADR-0007 records the only
  sanctioned fallback (a TURN node inside the tailnet) — not adopted now.
- **Relayed vs direct is not visible to WebRTC.** Tailscale DERP relays below the
  socket, so a relayed call looks like a direct one. The ICE summary reports the path
  WebRTC sees, and the report does not claim it can distinguish DERP.
- **Engine differences in `getStats()`.** The two shapes are handled with a fallback and
  a missing pair yields an honest "unknown" summary, but this was tested against
  fixtures, not against every WebView.
- **Echo cancellation / noise suppression / AGC are requested, not guaranteed.**
  WebView2 and WKWebView may ignore them; the settings copy says "requested".
- **Two physical devices were not available.** Nothing in this milestone was measured
  across two machines; the sync, camera ladder and reconnect paths are covered by
  tests and were verified in earlier milestones' test fixtures only. The matrix below
  is the script a second device should follow.

## Checks (this milestone, on the final code)

- `npx vitest run --reporter=dot` — 48 files, 550 tests, 0 failed (baseline 539).
- `cargo test --lib --offline -- --test-threads=1` — 885 tests: 880 passed, 0 failed,
  5 ignored (baseline 880 / 875 passed).
- `npx tsc --noEmit`, `npx eslint . --max-warnings=0`, `cargo fmt --check`,
  `cargo clippy --all-targets --offline -- -D warnings` — clean.
- `npm run build` — built.
- Browser: shell at 390/768/1440 — no page/console errors, no overflow. The web build
  only renders the "open the desktop app" notice, so Settings › Call and the cinema
  overlay are **not visually verified in a browser** here; they need the Tauri app.

## Two-device script (not executed here)

1. Both machines on the same tailnet, app installed, call mode `VIDEO_VOICE`.
2. A joins the room; B joins. Expect: audio both ways, video both ways.
3. Mute on A → B's participant state shows muted; A's OS microphone indicator goes out.
4. Camera off on A → B sees the camera-off card; A's OS camera indicator goes out.
5. Seek the movie repeatedly during the call → playback authority stays with the host;
   no call stutter beyond buffer-low pauses.
6. Turn Wi-Fi off on B for 5 s → reconnect overlay, then recovery; the movie resumes
   from the canonical position.
7. With ducking on, speak on A → B's movie volume audibly drops and returns on silence.
8. Leave the room → all tracks stop (`close()`), devices released, movie volume restored.
