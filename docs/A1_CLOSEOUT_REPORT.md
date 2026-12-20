# A1 closeout — native ownership, room teardown and worker evidence

This is part of prompt #10. Baseline: local A1 commit
`2f8a9c453dcbd0d4ef4b254d9d40644ddf17c1df`. No in-app source migration,
browser fallback changes, OS app launch, packages or hosted workflow.

## Confirmed problems and repairs

- **Selected episode could publish after it lost its room/source.**
  `app_runtime/social.rs::host_load_episode_media` previously remembered the
  transition ID without testing it after hashing. It also published the
  served manifest before the local player opened. The loader now performs
  verification on the blocking pool, publishes only after the exact room,
  transition ID and selected local path match, and makes readiness/start use
  that same owner. A stale success and a stale file-read failure cannot
  replace the current source or mark the new transition refused. An
  intentionally retired episode moves the playback-intent epoch, not the
  room/call generation.
- **Native episode retirement blocked the whole runtime and failed to start
  the next render worker.** The episode remembers the existing native view,
  takes the exact old player out of live state, aborts its owned render/event
  workers, releases the state mutex, and closes the old player before
  announcing/continuing only the still-current transition. The newly
  published player starts both workers. A standalone Cinema detach also
  clears its remembered surface when no player is attached yet; the next
  source must not inherit the destroyed view.
- **A stopped loopback media route left a live reader.**
  `media/stream/range_server.rs` now closes its own accepted socket handles
  and signals all blocked media reads, not only the accept loop. A per-range
  waiter records the wake generation before inspecting the cache, so an
  intervening write or stop cannot go unseen before sleep. Existing
  connection/response budgets and retry outcomes are unchanged.
- **A room could retain its host UDP listener.** The first three-cycle test
  observed zero remaining player owners, a free guest TCP port, and the
  host UDP port still unavailable after 5 s. A quiet event forwarder retained
  its own broadcast sender and did not stop when its peer disconnected. The
  room also retained its membership/connection map after teardown. The
  forwarder now owns only a receiver and exits on closure; teardown closes
  the owned Quinn endpoint, revokes the old room's membership handle, and
  prunes exact disconnected handles without removing a reconnect successor.
  Setup, normal close delivery and the existing 300 ms grace window stay.

## Exact scope audit

| Path / resource | Ownership, cancellation and remaining boundary |
| --- | --- |
| Host QUIC accept/forwarder | `HostSession` owns the accept task; leaving briefly flushes RoomClosed for seated peers, then aborts. Server drop closes its endpoint and live handles. Each event forwarder is tied to connection closure; unauthenticated startup retains the existing watchdog rather than sharing room state. Buffered/accepted request tasks still rely on socket close plus finite reads/ordinary file operations, not a global join barrier. |
| Guest reconnect, listeners and transfer | A guest has one reconnect worker (six backoffs, 250 ms to 8 s); leave aborts it and the listeners. Successful reconnect uses the existing room/source ownership checks and does not duplicate the native worker. The outer terminal-error/handle-retirement branch has not been tested against a simultaneous replacement precisely at the return boundary; do not extrapolate the ordinary reconnect/leave checks to every scheduling interleaving. Cache/transfer uses the M33A room/source claim and aborts the displaced handle. Loopback teardown checks owned workers, Arc counts and re-binds to the old ports; no extrapolation to a whole-day physical soak. |
| Range listeners and requests | One listener and up to eight response workers per guest route. Stop closes accepted sockets and wakes waiters. Existing network and buffer timeouts still apply during normal playback. An OS disk/driver syscall already in progress cannot be pre-empted by the socket cancellation. |
| Native player and presentation | Render/poll workers check the actual player and room identity; room controls and drift still use `RoomPlayback` and the Rust clock. Episode retirement's potentially blocking close is outside shared state. Final LibMpv attach/detach and some short control calls still take shared state to protect the raw OS view and same-source publication. Moving those requires a verified native view lifetime boundary on each platform. |
| Local file/cache/schedule | Episode file hashing no longer blocks a Tokio worker; the result has no ownership after supersession. Shutdown cannot stop a kernel file read already running but its result cannot publish. Existing infrequent SQLite calls still under the state lock include retention enumeration and interrupted-session recording on `leave_party_if_current`, and scheduler terminal-status validation at `record_preload_worker`. No claim of a completed global latency sweep. |
| Other boundaries | M33A creation/cancellation, generation-bound rendition and provider fences stay in force. Direct file open/initial position, emergency provider pause and local volume/track presentation are not a second canonical playback authority. The A1 provider backend seams and automatic browser opening defect remain assigned to later prompts. |

Production room generation changes are limited to real create/join/leave, not
ordinary episode/rendition/provider switches. The original A1 report and ADR
describe the closest pre-closeout tests, not this turn's exact post-fix run.

## Local results

- Rust 1.98.0 on Apple Silicon, T7, one offline build/test worker. Formatting, strict all-target/all-feature Clippy, and the serial workspace gate passed: **1,563 passed, 0 failed, 16 ignored**. The full run used the existing local real libmpv and synthetic rendition media.
- Five targeted tests passed. Three same-runtime host-create/guest-join/leave cycles ended with no owned player or transfer workers and both old ports re-bindable after **313 / 314 / 314 ms** respectively. The parked reader closed within its 1 s assertion (observed below 1 ms, versus the 5 s ordinary range wait). A paused old player close left the shared mutex immediately acquirable by another thread. Both delayed successful and failed episode reads were withheld from their replacement transition.
- The prior diagnostic run showed release failure only for the old UDP port, not the host/guest player, runtime ownership flags or guest TCP port. The final test keeps the same 5 s ceiling; no limit was raised to make it pass.
- Existing workspace coverage includes episode EOF on the real native player, local audio and native/software surfaces, range-backed playback, rendition switching and reconnect. No frontend source or dependency lock changed in the closeout; the existing A1 860-test frontend/build result is for the unchanged frontend tree.

Physical two-device, long-running
RSS/CPU growth, real provider credentials, actual installed browser and
cross-platform hosted CI are not accepted here.
