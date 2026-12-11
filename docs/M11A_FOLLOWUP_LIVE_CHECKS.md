# M11A follow-up — live provider-browser and two-device acceptance checks

Date: 2026-12-12. Branch `integration/m0a-baseline`, HEAD `b20cb25`, tree clean.
Host: this Mac (macOS, Apple Silicon, Aqua session), Chrome 158.0.8127.108,
Tailscale CLI 1.106.4. No product code was changed: neither check produced a
confirmed defect.

Scope: only the two M11A checks that were still open —
`Integrated YouTube playback` / `Companion Chrome/Edge` (live provider-browser
playback) and `Two-device synchronized playback`. Everything M11A/M11B already
evidenced stands and was not rerun.

| Check | Result | Why |
| --- | --- | --- |
| Live provider-browser playback (YouTube in a rendered browser surface) | **BLOCKED** | No browser engine on this host can open a live YouTube session from the automation context (evidence below). Live YouTube endpoints and the bridge's contract *were* verified from this host. |
| Two-device playback / synchronisation over Tailscale | **BLOCKED** | Tailscale is stopped and no second authorised device or tailnet session exists on this host. |
| Release verdict | unchanged | M11B stays conditional for a macOS Apple Silicon private beta, no-go for public release. |

## Live provider-browser playback

What was verified live from this host (real network, real payloads):

- `curl https://www.youtube.com/` → HTTP 200.
- `curl "https://www.youtube.com/oembed?url=https%3A%2F%2Fwww.youtube.com%2Fwatch%3Fv%3DM7lc1UVf-VE&format=json"`
  → HTTP 200, 445 bytes, `title`, `author_name`, `thumbnail_url` present —
  exactly the three fields `src/youtube/bridge.js` maps into
  `metadata = { title, channel, thumbnail }`.
- The same request with `Origin: http://127.0.0.1:1420` (the loopback player
  origin the bridge runs on) answers `access-control-allow-origin:
  http://127.0.0.1:1420`, so the in-page oEmbed read the bridge depends on is
  still permitted today. This is the one live-provider fact that can be
  asserted without a rendered player.

Why a rendered session could not run:

1. **Real Chrome cannot start in this environment.** Launching
   `/Applications/Google Chrome.app` with `--remote-debugging-port` and a
   throwaway `--user-data-dir`, headless (`--headless=new`, then with
   `--disable-gpu --use-gl=swiftshader`) and then headed, both ends in
   `FATAL:content/browser/gpu/gpu_data_manager` plus repeated
   `Network service crashed or was terminated`, and the CDP session never
   answers. Running the same command outside the OS sandbox needs a person to
   approve it, which was not available in this session.
2. **The built-in browser reaches the app but not YouTube.** A harness page on
   the project dev server drove `src/youtube/bridge.html` from a null-origin
   frame (the origin the production WebView parent presents). The bridge page
   and its script loaded, but every YouTube request failed at the network
   layer: `https://www.youtube.com/iframe_api` and the oEmbed call both
   `net::ERR_FAILED`, so the bridge reported its bounded startup failure and no
   player was created. The same hosts answer HTTP 200 to `curl` on this host,
   so this is a per-browser egress difference, not a product failure.
3. **The desktop app runs but opens no window from this context.** The bundled
   binary (`target/release/bundle/macos/Movie Party.app`, version 0.9.9, built
   Dec 11 10:16 local, i.e. at or before `5320be8`, 33 commits behind HEAD) now
   starts and stays alive (20 s run ended only by `timeout`; second run alive
   when stopped, empty log) instead of M11A's exit 134. `CGWindowListCopyWindowInfo`
   shows no on-screen window owned by it, so there is no surface to play a
   provider video in, and no UI is reachable to start a party.

Consequence: the acceptance criterion "a real provider video plays, pauses,
seeks and reports through the production bridge in a browser" remains
unobserved. Nothing here contradicts it; the bridge contract and its live
YouTube prerequisites check out.

## Two-device playback and synchronisation over Tailscale

- `tailscale status` → `Tailscale is stopped.` (CLI 1.106.4 installed). Starting
  the daemon needs `sudo tailscale up` and connects the owner's network, which
  this batch is not authorised to change.
- No second device, Windows machine or second account is reachable from this
  host, and the owner's Tailscale sign-in cannot be performed by the agent.
- Nothing was simulated: no loopback run is being counted as a two-device
  result. The in-process loopback evidence in `src-tauri/tests/m2_integration.rs`
  (strict sync, readiness, play/pause/seek, disconnect, reconnect guard) is
  unchanged and still the only executed evidence for the sync protocol.

## Owner checklist (short)

Live provider-browser playback, on this Mac:

1. Sign in to Tailscale (menu bar app) if a party is intended; not needed for a
   local YouTube check.
2. Launch Movie Party normally (Finder), open a room, choose a YouTube link,
   and confirm the video plays with title and channel visible.
3. Pause, seek and resume from the room controls; the stored snapshot should
   follow each action within a second.
4. With Chrome signed in to YouTube, enable the companion
   (Settings › Companion), load the extension, open a provider tab and confirm
   the desktop shows the tab's media state and can pause/seek it.
5. Record the app version, the provider, the video id and the observed
   timings; compare against `docs/M2B_TWO_DEVICE_PROCEDURE.md` for the
   two-device run.

Two-device playback:

1. Bring two devices onto the same tailnet, both signed in to Movie Party.
2. Follow `docs/M2B_TWO_DEVICE_PROCEDURE.md` (host start, countdown, sampling
   `Drift` every 5 s, pause/seek burst, disconnect and reconnect).
3. Record P95 drift, correction count and reconnect time, plus CPU and memory
   on the host, and whether the guest resumed at the host position.

## Reusable harness (committed)

The null-origin harness used in step 2 above is `src/test-ui/m11a-live-harness.html`
with `src/test-ui/m11a-live-harness.fixture.ts`. It iframes
`/src/youtube/bridge.html#video=<id>&lease=<lease>&parent=null` from a sandboxed
(null-origin) frame and renders each report the app's `acceptsMessage` guard
accepts. Open it through the dev server at
`http://127.0.0.1:<port>/src/test-ui/m11a-live-harness.html`; run it where the
browser can reach `youtube.com` to see real metadata. On this host every YouTube
request fails at the network layer, so the page shows `error: 1001` and
`metadata: unavailable` — the real contract output, not a stubbed pass.

