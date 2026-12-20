# M33A — Transactional room creation and playback recovery

Original Movie Party prompt **06 / 21**. Baseline:
`8ff6c51c9c6374ad03c53daf2cd93560afd5c9d0`. Changes are limited to
source ownership, room creation, rendition settlement and recovery. This
does not start prompt 07 or certify a release.

## Confirmed defects and closure

| Prompt unit | Confirmed defect and change | Evidence |
| --- | --- | --- |
| 1. Stale rendition reconciliation | A manifest request occurred before capturing its room and connection; both failure and generation-mismatch tails could assign the old manifest and error into the next room. Source claims now bind room ID, generation, authenticated transport instance, active media, operation epoch, and where applicable the offer epoch. The claim governs publication, player/seek state, retries and acknowledgement. | `m33a_delayed_canonical_success_and_failure_cannot_restore_old_media` delays outcomes behind a barrier then replaces room/media/player/transfer/error; both stale results are discarded. `m33a_same_room_newer_request_owns_final_recovery_and_disk_stage` covers supersession without leaving. Existing unrelated/late abort and replay tests retained. |
| 2. Transactional replacement | The old guest range server, transfer task and player formerly stopped before the first manifest response. Only one speculative stage is admitted. The original remains live while the new source is gated, with a bounded 16 demand chunks plus the verified opening chunk, a muted real player probe, source integrity checks, and a private staging directory for new cache entries. An atomic state swap installs the new source, retires only old owned tasks, and keeps readiness truthful; failed stages close their own player/listener/task and remove temporary data without replacing other caches. Host open failure keeps the original player/served identity, and a new decoder is not published until it opens. | Pending/failed cache publishing tested, same-file cache map shared under one lock, prior unreadable candidate/fallback and consent/cancel/audio checks preserved. Partial or unavailable ranges fail explicitly; disk IO errors are handled without filling the physical disk. |
| 3. Partial original | Reopening a sparse cache after discarding its worker claimed success with unavailable bytes. Failed staging now preserves the existing original session; an incomplete or missing cache is explicitly paused and marked unready. **Retry movie** resolves the current authorized canonical source; no promise of uncached original bytes. The active transfer can use a new transport for the same room, never another room's cache. | `m33a_partial_original_is_preserved_but_not_declared_ready`, existing sparse-cache/range/transfer tests and real recovery against existing clips. |
| 4. Settlement | Commit for a different operation/episode is rejected; replay retains the applied-switch ledger and acknowledges without reload or historical seek. A guest ACK is bound to the original connection and observed source. The host installs the pending-ACK ledger before publishing the commit and does not resume while a connected seat has not verified its source. An unresolved seat gets an explicit retry status; a disconnected seat does not block playback, and reconnect can learn canonical media. Encoder cancellation, bitrate benefit checks and Original default remain. | Existing duplicate/stale ACK, bounded retransmit, offer supersession, newer playhead, bad manifest, missing-encode/consent and benefit-guard tests; runtime-backed M28A switch/resume/reconnect retained at the same assertions. |
| 5. Transactional room creation | Generic creation previously bound the room before browser launch, and stale browser errors could leave an invitation alive, while the frontend always cleared whichever busy state was visible. The new owned IPC stages its source first, guards atomic publication, and uses the same ID for create, acceptance and cancellation. A late cancellation cannot close a newer room. Native and selectable provider sources and Continue Watching keep their correct routes. | `m33a_source_launch_failure_and_both_cancel_windows_leave_no_room` injects normal launch failure and cancellation after listener bind and after room publication; old IDs cannot end a newer room. `providerLifecycle.test.ts` checks exact owned IPC payloads and explicit recovery. No installed browser was opened. |
| 6. Stress | Cached and running workers bind to the exact published source identity; old player observations, frames, drift corrections and late joins cannot attach to a newer room. Range handles also close by ownership even if abandoned before the listener first runs. | `m33a_mid_transfer_role_switch_retires_the_exact_old_worker` uses real loopback QUIC, a live range request and a deterministic barrier immediately before its old write, then turns that guest into the host of another file. Existing suite covers repeat/rejoin, source removal, cache/transport failures, simultaneous commands, and EOF. Physical SSD removal and sleep/wake were not executed on the owner's Mac. |
| 7. Real player | Used the existing staged Apple Silicon libmpv and authorized generated H.264/audio fixtures on the T7. No installed app, personal browser/profile, external provider, Keychain or production account was used. Real runtime runs are distinguished below from hosted browser and owner acceptance. | Existing native-surface, range, audio, EOF and rendition suites; no frame-delivery or realtime encode threshold was relaxed. |

## Regression found during final verification

- An exact repeat of the real M28A run exposed an intermittent race: after
  the replacement had installed, pressing Play before the independently
  delivered source receipt could silently drop the request. It is now held
  for this exact switch until source proof and normal peer readiness arrive
  in either order. A different receipt cannot satisfy it; pause, successful
  seek or return to lobby cancels it. Countdown and seek refuse to operate on
  an unverified replacement rather than addressing the guest's old source.
- The full Rust gate also exposed a stale task handoff when a player was
  absent: a request to replace the polling/render loop could return without
  retiring the old handle. Both owned tasks now abort on that path too. The
  existing event-loop retirement regression remains intact.

- The existing two-real-player episode test previously clicked Ready after
  an arbitrary 300 ms. It now waits for the genuinely published guest player
  in a fresh fixture cache, keeping all frame/position/episode assertions.
  The join's delayed work is scoped before the wait; a display attaching
  during initial source opening is bound from the current view, not treated
  as a different room/source.

## Actual local gates

- Rust 1.98.0: 1,552 passed across the locked workspace, no failures, 16 intentionally ignored (1,421 passing library tests). The ignored cases are separately gated browsers/managed profiles and long soak, not passes. Rustfmt and strict all-target/all-feature Clippy passed.
- Seven deterministic M33A cases, eight room-rendition tests and the historical event-loop retirement regression passed. Actual macOS libmpv checks proved native frames, audio, EOF, bounded range responses and automatic episode advance; the original M28A scenario actually switched, failed back, played, paused, restored position, resumed and recovered after a disconnect.
- Frontend: 852/852 tests across 74 files, strict lint, TypeScript/Vite build, frozen offline dependency lock, and 0.9.10 version agreement passed. The production budget passed at 759.97 KiB JS / 152.82 KiB CSS / 39.46 KiB largest media asset (limits 760 / 160 / 128 KiB).
- Explicit 640×480 strict local timing: 29.9/30 steady delivered FPS, 0 steady frame drops, 0 decoder drops on the 640×480 authorized fixture (8-second interval); the unchanged 90%-of-source threshold was enforced. Its 12-second real AVFoundation encode took 5.10 s (×2.35 realtime), above the unchanged ×1.0 floor. This is a targeted Mac measurement, not validation of representative 1080p coverage or a long playback soak.

## Verdict and remaining acceptance

**CONDITIONAL GO for this local engineering checkpoint**, not release or
physical acceptance. Hosted Windows, all ten real Chromium scenarios, actual
provider/browser integrations, Tailscale on two physical devices, real SSD
disconnect/disk exhaustion, sleep/wake, and the long soak/designated-machine
matrix are separate. No GitHub workflow was dispatched for this prompt.
