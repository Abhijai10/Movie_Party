# M33B amendment — Room communication, Ghost and Privacy

**Local implementation checkpoint, physical media and PiP acceptance open.**
Starting point: `e785204c2b14becc148210a177de0760f3397c50` (#16).
Scope is the active room's existing call and its in-app presentation only.
This is not a new engine, device policy, remote capture capability or provider
integration.

| Requested behavior | What actually ships and the evidence |
|---|---|
| One room-owned call | The single `useRoomCall`/receive-audio sink remains above view and playback changes. The lease follows room, generation, self, authorized peer presence, mode and capture revision; neither screen, source, adapter, iframe, Ghost nor a merely pending creation changes it. Lobby, Ready and Cinema use its same stream objects. Source replacement that actually creates another room retires the old owner as before. |
| Visible accessible modes with existing shortcuts | Compact labelled toggle buttons in Lobby, Ready and Cinema; labels and pressed state distinguish enter/exit. Buttons are outside the Cinema idle dock, are keyboard reachable, and expose Ctrl/Cmd+Shift+M/P while the app owns focus. Focus moves to the active mode's exit. A mode that carries into another screen or to Home after ending the room exposes its exit there. |
| Ghost is presentation only | Ghost hides social overlays while the room, capture lease and playback continue; no device action/revision change. Camera/mic do not become on/off merely from a Ghost change or from peer presence. |
| Privacy stops outgoing tracks | Opening Privacy immediately suspends the existing capture owner, closes the peer links per the existing Privacy policy and stops its audio/video tracks before awaiting IPC. An outstanding permission result is stopped and discarded. Mode changes start listen-only, and an IPC failure can recover listening without reacquiring either device. |
| Do not restore devices on exit | Device IPC requires the exact room generation and capture revision. Attempts from before Privacy or before a call-mode transition are stale even if the room is the same. While private, the runtime rejects outgoing signaling, ignores incoming call frames before updating its ledger and keeps devices off; after exit the new always-listen-only lease can acquire only the exact device explicitly enabled. Settings enumeration never requests capture; the paired phone command allowlist has no camera, mic or mode controls. |
| Same real receiver on each scene | Call tiles and group indicators use the peer connection's live/unmuted tracks rather than treating room membership as proof of a camera or microphone. The same track may mute/unmute/end and report a new presentation without creating another media session. Synthetic track/receiver tests check actual enabled/stopped resources and sender identities, not only booleans. |
| Fullscreen and integrated focus | The Cinema fullscreen control changes the trusted main window, not the iframe or the call owner. The official embed's own fullscreen button is disabled through the supported `fs` setting and its frame is not delegated fullscreen, PiP, camera or microphone; the room's buttons remain outside the frame. The app shortcut does not impersonate a global key while a cross-origin frame or another app owns focus. |
| PiP and other platform boundaries | Mac native PiP really moves the existing video layer. State now checks the native window rather than a nonexistent webview, with visible standard Close to return and explicit movie-only copy. Its always-on-top window does **not** host a call tile, call stream, or separate mode controls; the same call/controls stay in the main app. Windows native PiP remains unavailable; no unverified document PiP is opened. Combined floating call video remains an open requirement, not a pass. |

References for installed behavior contracts, not proof of physical playback:
[YouTube iframe player parameters](https://developers.google.com/youtube/player_parameters)
and [Tauri window API](https://v2.tauri.app/reference/javascript/api/namespacewindow/).
No arbitrary website player, provider/account capability, companion permission,
automatic browser launch, call wire policy, dependency or CI gate was added.

## Local verification

- Locked frontend dependencies were unchanged; strict ESLint, 876 Vitest
  checks across 78 files, TypeScript, Vite, fixture/bridge syntax and the
  original bundle limits passed. Exact sizes: JS 755.4 KiB (budget 760), CSS 153.6 KiB (budget 160), and
  largest asset jetbrainsmono-100-800-normal-B9CIFXIH.woff2 39.5 KiB (budget 128). An intermediate render regression from an omitted icon import
  was caught by the suite, fixed and rerun. The call tile's bounded position
  now reserves room for both the top controls and the bottom playback dock.
- Rustfmt and Rust 1.98.0 locked/offline workspace Clippy with all targets,
  all features and denied warnings passed. The exact serial workspace
  passed **1,585 tests**, 0 failed, 16 intentionally ignored (15 browser and
  one multi-hour test), in 28 harnesses. M33B scoped regression: 5/5. A
  separate actual HTTP fixture confirms a paired synthetic phone cannot
  activate camera/microphone or exit desktop Privacy. Windows-only native
  execution does not count as passed on Mac. An intermediate old test
  assumed a default-on camera; its final version verifies explicit ON,
  OFF and the same peer values instead of weakening the assertion.

- Local/native and authorized direct-video checks exercise real bundled
  libmpv and the existing room authority; the direct source fixture includes
  two authenticated runtimes, chat, call signals and rejoin. The existing
  public YouTube fixture uses synthetic official-player observations and
  standard room signaling; the website fixture is manual and never launches
  a browser. The local React scope matrix covers those projections and
  navigation without pretending a cross-provider title change is supported
  in place. An arbitrary integrated webpage is still not shipped.
- No actual camera, microphone, provider account, physical phone, installed
  app or browser, actual fullscreen transition or floating macOS window
  was operated. The updated browser fixture is ready for final hosted checks
  but was not executed here. The previous product timing thresholds and
  compatibility target were not weakened. No new package, hosted CI, remote
  push or prompt #18.
