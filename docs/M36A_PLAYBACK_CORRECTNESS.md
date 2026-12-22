# Synchronized playback correctness

## Scope
Local engineering work on top of Mac layout 0.9.12 (`761a3a8`, a direct child of published `4245e83`). No installer or hosted release was changed. This is the first numbered step after the independent master baseline, not product-wide approval.

## Why this change was needed
Two tests against the original implementation failed: when a real authenticated client reported 200 ms, the host recorded 5,000 ms; a roster containing only a disconnected guest incorrectly passed the group readiness gate. A readiness request sent on one QUIC stream can also finish after a newer retreat on another, so message delivery order cannot grant or revoke authority.

## Contract
- A readiness receipt identifies the room, authenticated device/seat, stable source and current source revision, and monotonic per-connection intent. The receiver accepts identical retries idempotently and rejects older or conflicting votes. Unsigned device labels and path/URL strings are not used to identify a voter.
- Ready is an intent, not a duration. The UI distinguishes a pending vote from acceptance, refusal, invalidation and retreat. An eligible local adapter, timeline and group gate are separately checked before a scheduled PLAY can commit.
- The 5-second constant is a policy gate, never a measurement. The native receiver uses measured milliseconds, sparse-contiguous cache evidence, a verified complete local file, or a bound provider adapter as appropriate. A fully buffered short clip need not invent five seconds of content; a locally cached small direct clip is proven complete by coverage of *every* validated range, not simply by file size.
- Paused playheads still report material buffer changes and threshold crossings. A buffer recovery returns control to the existing coordinator; it is not itself PLAY authority.
- A held direct decoder compares room, ticket, source and playback epoch, operation in flight, latest committed operation and canonical position again before swap. A mismatch discards only the candidate decoder. Healthy media, chat, calls and membership remain owned by the existing session.
- The room's group gate aggregates the eligible roster and PLAY waits for per-device answers to the same operation. A disconnected seat is not a ready vote. An unready/retracted vote or departure of the last guest cancels an outstanding countdown.

## Verification and limits
Baseline command: `cargo +1.98.0 test --locked --offline -j1 -p movie-party --lib m36_ -- --test-threads=1 --nocapture`. Baseline: 0/2 passed. Compile/test caches and scratch evidence were on the T7. Real QUIC loopback evidence is not two physical machines; native synthetic MP4/WebM are not proof of provider accounts, DRM, remote WANs or operating-system sleep. No new playback engine, provider integration, transport service, or installer was added. See the latest verification receipt below for exact dispositions.


### Final local receipt, 22 December 2026

Environment: Apple Silicon Mac, locked Rust 1.98.0 offline with a single Cargo worker, packaged macOS libmpv, Node 26.7.0, Vitest 4.1.12, matching existing pnpm lock. Build, test scratch, logs and media were on the T7. TypeScript used no emit. No installed app, original main checkout, Windows installer, external account, hosted action or remote branch was modified.

| Acceptance case | Observed result |
|---|---|
| Ready then Back; lost/duplicated/reordered request or ACK | In each real direct runtime the immediate retract prevailed. The first real accepted host acknowledgment was discarded by a test-only receiver hook; the production bounded retry obtained a second response on a new transport sequence. Repeated equal ballots were idempotent; the earlier Ready was refused after the higher retract. Current host ignores its delayed aggregate echo. |
| Slow/reconnecting/removed participant, host plus one/two/three guests | Separate authenticated seats on loopback. At each size the 200 ms seat blocked; replacing that seat’s observation with 6,350 ms cleared the block. The 43 existing group-runtime cases also passed, including late join, rejoin, removal and named blockers. A roster of disconnected seats alone never allowed play. |
| Stationary player; buffering/recovery | The real poll loop with deterministic decoder observations stayed paused at 1,200 ms as headroom changed from 180 to 6,320 ms. Native MP4/WebM exercised actual libmpv. Recovery does not auto-start; a new host start is required. A small completely cached clip counts as complete, not as a fabricated number. |
| Guest retracts during armed play; last guest disconnects in Ready Check countdown | Both actual native-room fixtures cancelled the pending operation, remained outside PLAYING past the deadline, and reconnected without restarting the old operation. Final disconnect test invoked the same three-second countdown command as the UI. The guest UI never offers host-only start. |
| Replacement versus seek/leave at deterministic barriers | Held a genuine prepared decoder at publication; a newer distributed seek won. At a 1,250 ms canonical target the independent MP4 players measured 1,250/1,250 ms and WebM 1,300/1,300 ms (120 ms tolerance). Original decoder identity, room generation and chat remained; call signaling was exercised. After leaving, a second late completion was discarded and did not recreate the room, decoder or connection. |
| Replacement versus Play, Pause, lobby and competing replacements | Inspected the shared room/ticket/playback-epoch/current-operation/position gate, with active operations refused at entry and publication. Concurrent preparations do not replace one another. Seek and leave were the individually barrier-driven native races; a separate physical run for every ordering is not claimed. |
| Duplicate Play, Pause, Seek | Replayed all three exact operation IDs on the real authenticated transport and verified the host’s commit counter stayed unchanged. Guests reject an orphaned commit where no matching operation is pending. |
| Source-specific behavior | Local file group, direct MP4/WebM and official selected-provider/YouTube observation fixtures exercised. Provider adapter readiness is not a measured buffer duration. An intentionally manual external site never votes. Mixed versions fail closed rather than negotiating unsupported readiness; external provider accounts or protected media were not tested. |

Final command sequence: `cargo +1.98.0 test --locked --offline -j1 -p movie-party --lib --no-run`, then run the resulting test executable with each listed filter, `--test-threads=1 --nocapture`. The final compile took 41.55 seconds. Native filters/counts: `m36_` 4, `back_to_lobby` 2, `coordinator_update_mirrors_host` 1, `m13_group_runtime` 43, `sync::consensus::tests` 6, `sync::local::tests` 6, `play_commit_after` 2, `ready_state_and_buffer_status_survive` 1, `request_play_countdown` 2, `buffer_recovery_reports_real_percent` 1, `two_peer_iframe_observations_confirm_same_revision` 1, `guest_confirms_identity_before_video_ready` 1, `p1_real_party` 1, `direct_webm_party` 1. Total **72 passed, 0 failed**. `tsc --noEmit` passed. `vitest run --maxWorkers 1 --no-file-parallelism --no-cache src/sync/readyQuorum.test.ts src/views/p2Contracts.test.ts src/views/directVideoContracts.test.ts src/views/endOfMediaContracts.test.ts`: **56 passed, 4 files**.

Full operation receipts from final native fixtures:

| Fixture | Play | Pause | Seek |
|---|---|---|---|
| MP4 | `01a29e27-ced5-7e50-a3b0-dbc2c5fa47ff` | `01a29e27-d2f8-7af2-a59c-49cdbe87ef47` | `01a29e27-d80b-7a91-9d19-8c64d4dad663` |
| WebM | `01a29e28-01bd-7992-9b9e-4316d1015229` | `01a29e28-0606-70d3-8a0b-3628e38b216d` | `01a29e28-0abe-7e52-b514-eda76c061799` |

**Initial checkpoint verdict (superseded by stricter follow-up below):** GO for independent review of this local playback slice. No public-release, mixed-version, physical sleep, real-provider subscription, WAN or product-wide certification. The specified connection-interruption case was exercised instead of sleeping the owner’s live Mac. Further numbered work was not started.

### Independent review follow-up: prove actual pause, not just room state

The first checkpoint verified that the coordinator entered buffering, not that both independent libmpv clocks actually stopped. The follow-up ran the production guest buffer-report entry point during playback. With 190 ms and a starvation signal, both MP4 and WebM timed out waiting for a physical decoder pause (`did not observe both actual decoders pause after guest starvation`). These were synthetic media clips in real native players on one Mac; no external media or accounts were involved.

The fix sends strict-buffer pauses through the existing RoomPlayback/native adapter, handles the current host’s buffering-state notification without dispatching twice, and cancels a Play that has not yet committed. Recovery must leave both positions stationary; only a new host Play operation advances the movie. A queued report belonging to a departed session cannot pause its replacement.


#### Final follow-up evidence (supersedes earlier source-only cases)

Automated verdict: the M36A correctness slice passed locally at this follow-up tree. This is not a public release or independent product sign-off.

- **Route readiness:** a real authenticated host/guest exchange accepted and retracted local-file, negotiated generic-link and selected YouTube adapter votes. Changing generic generation invalidated the old selection; a later stale ballot was rejected. Before the selected-content acknowledgement the host explicitly refused Ready; after it, the new request was accepted. Direct MP4/WebM exercises use genuine native decoders. Generic/official source metadata and observed browser capabilities are controlled adapter fixtures, not evidence of licensed playback. Manual web pages never become synchronized routes.
- **Lost/delayed/duplicate intents:** cancelled an uncompleted application request on its own actual QUIC stream; no host vote was recorded. The next stream delivered the unchanged intent. The host idempotently accepted equal retries and rejected an older Ready delivered after a newer withdrawal. Dropping the first accepted receipt triggered an actual production retry, not a fabricated acceptance. This tests application-level cancellation/response loss, not network packet-loss statistics.
- **PREPARE and roster:** the guest received a real in-flight Play Prepare before withdrawing. Releasing its delayed answer did not commit playback. Real 2/3/4-member rooms blocked on 200 ms and admitted 6,350 ms; the fourth seat was removed through the host action, and replay from that seat could not restore its vote. Closing the last fixture guest connection interrupted a real three-second countdown; automatic reconnect did not resurrect the operation. No physical sleep or public-network test was claimed.
- **Stationary headroom:** the actual poll loop consumed deterministic decoder telemetry (180→6,320 ms) at unchanged position 1,200 ms, and separately computed about 4,800→10,800 ms from real contiguous sparse file writes of 1→2 MiB while paused, when the decoder reported no buffer duration. The second value is an estimate from bytes and duration, not direct decoder telemetry.
- **Replacement ownership:** separately controlled competing request, lobby retreat, completed Play, completed Play/Pause round-trip, real prerolled source vs completed seek, and prerolled completion after leave. Wrong task did not publish; old player handles remained valid. Chat and call signaling continued; this does not claim a physical video call.
- **Clock and replay evidence:** both genuine players were already moving; a guest starvation report at 190 ms led to actual pause. Reporting 6,250 ms recovered to Ready Check; positions remained unchanged for another 350 ms until fresh Play. Independently replayed the original Play/Pause/Seek host COMMIT payloads in reverse order as well as duplicate guest replies. No new commit or unwanted movement.

**MP4**

- M36A actual strict pause/recovery: reported 200ms and 190→6250ms headroom; held decoder positions (266, 266); both advanced only after new host play
- M36A guest consumed all three exact committed host payloads, sent in reverse order; unchanged commit counter 4 and position 1250ms
- M36A replayed op IDs play=01a29e3a-5c80-7292-a6ed-4a99fc84b72e pause=01a29e3a-65c0-7a62-b350-744b3d7480ae seek=01a29e3a-6adc-7bc3-a31c-7bbde3075e82; no extra commit
- M36A completed seek: host=1250ms guest=1250ms; held replacement discarded; viable decoder retained; OP=Some("01a29e3a-6adc-7bc3-a31c-7bbde3075e82")

**WebM**

- M36A actual strict pause/recovery: reported 199ms and 190→6250ms headroom; held decoder positions (300, 300); both advanced only after new host play
- M36A guest consumed all three exact committed host payloads, sent in reverse order; unchanged commit counter 4 and position 1300ms
- M36A replayed op IDs play=01a29e3a-c33a-7592-b313-1094fb86acdb pause=01a29e3a-ccd3-7521-8ada-c42ce925bd5e seek=01a29e3a-d1bb-7780-920e-60a0be63ab61; no extra commit
- M36A completed seek: host=1250ms guest=1300ms; held replacement discarded; viable decoder retained; OP=Some("01a29e3a-d1bb-7780-920e-60a0be63ab61")

Command: `cargo +1.98.0 test --locked --offline -j1 -p movie-party --lib --no-run`; then the resulting binary using `--test-threads=1 --nocapture` with these filters: `m36_` (6), `p1_real_party` (1), `direct_webm_party` (1), `buffer_recovery_reports_real_percent` (1), `play_commit_after` (2), `back_to_lobby` (2), `sync::local::tests` (6), `m31a_chat_rejects_old_room_generation` (1). Final focused run: **20 passed / 0 failed**. These counts overlap the earlier checkpoint; they are not added to obtain a larger unique test count. No M36B, installer rebuild, remote push, public release or hosted CI.
