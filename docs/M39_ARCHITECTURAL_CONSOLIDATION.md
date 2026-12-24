# M39 — Runtime ownership and performance consolidation (local engineering)

Baseline: accepted M38 `3ddfb31152a58ef3dc8e9aa91d5c42078b16d55c`.
This batch does not change the release channel, installed application, Windows
bundle, owner's main checkout, protocol schema, subscription provider support
or the no-rented-server topology. The arbitrary remote Web Cinema portions of
M37B/C remain on HOLD; only approved clear finite fMP4 HLS/MP4/WebM and
eligible YouTube are accepted native/official routes. Tests of older
companion/browser internal machinery use synthetic evidence: their success is
not provider licensing or live subscription playback acceptance.

## Production ownership inventory

`node scripts/audit-production-controls.mjs` on the integrated source indexes
638 controls/entrypoints, 134 reachable UI modules, 189 registered commands
and zero missing bare IPC commands. This is reachability, not a certification.
The following path inventory adds runtime and lifetime ownership to that ledger.

| Runtime journey | Actual product entrypoint and authoritative path | Ownership / failure boundary |
|---|---|---|
| Startup, local profile, identity | `lib.rs` Tauri setup, `AppRuntime::init_db_at`, OS key store, SQLite, onboarding | One process identity + DB; no network service or decoder needed just to start Home. Preserve owner preferences. |
| New party / local resume / native HTTPS | `create_owned_party` → `PartyCreationRequest` → `creation_tx::OwnedPartyCreation` → `create_local_party_checked`; HLS/direct validation in `direct_video` and `media::direct` | Generation-stamped creation. Older staged lease cannot publish. QUIC authority published once. Framed HLS remains native fixed byte callback, not nested URL retrieval. |
| Join / invite / reconnect | `join_party`, invitation validation, authenticated QUIC accept, `guest_media_tx::RoomSource`, `reconnect_guest_transport` | Exact room generation and connection. Reject stale callbacks and same-invite old delivery. Closing a room closes only that generation's client/server. |
| Membership and readiness | `mark_ready`, `readiness.rs`, authenticated seat receipt, roster, `LocalSyncCoordinator` | Membership is attributed by device; room controls stay host-authoritative. Bounded disconnected projection, no inherited readiness. |
| Player attach / resize / detach, tracks | `lib.rs` native surface commands → `NativeVideoSurfaceState` + `RoomPlayback`; `media_owner` native local track and presentation methods | One current physical player; source/generation capture and exact readback. Track/property operations cannot migrate to a replacement. OS handle lifecycle remains a critical boundary. |
| Play/Pause/Seek, phone controls | `host_play_if`, `host_pause`, `host_seek`, guest CONTROL_REQUEST, `PlaybackIntentScope`, `RoomPlayback` receipts and coordinator | One distributed clock and one current adapter; no local second player or fabricated play. Phone server `mobile.rs` uses scoped room/device permissions and `mobile_commit_gate` before same canonical commands. |
| Guest native transfer / range / rendition | `guest_media_tx` claim, `guest_prepare_media_claimed`, authenticated manifest/chunk, staged cache/range, `rendition_switch` | One source/cache owner, bounded demand, identity validation before publication, current-source checks after awaits, terminal commit acknowledgement. Stage integrity hashing outside room mutex. |
| Call, chat and reactions | `submit_call_signal_for_scope`, generation+capture revision, `CallSignalLedger`, `src/call/peerMesh.ts`, `send_chat_message_for_room` | Physical call tracks/RTCPeerConnections independent of movie; per-device call intent, bounded history, room retirement clears old audience; coalesced movie volume mailbox consumed by current decoder. |
| Provider navigation / official YouTube / manual | `create_owned_youtube`, approved `launch_provider` / prepared-provider IPC, `provider_room`, `provider_playback`, `youtube`, `manual_website` | Product authorization guard; authenticated source selection; guarded external manual destination; supported native HLS not a web browser. Current provider poll owns one room/transport and only queries generic descriptor in a generic mode. |
| Storage / watchlist / Continue Watching | Watchlist commands + SQLite and peer `WatchlistSync`; `social.rs`; `continue_watching.rs` | Inbound watchlist frame merges in one SQLite transaction outside room mutex, tombstones propagate, delayed history cannot overwrite newer record. Social replies and mirrors apply only to their current owner. |
| Failure / end and retirement | `resilience::recovery_plan`, `apply_recovery_to_state`, `room_lifecycle::EndedRoom` | Explicit room end retires both local and remote resources, leaves local cache retention decision, preserves private history; media failure leaves call/chat; call off does not detach movie. |

The old `launchGenericLink` TS export has no current UI callers, but the
corresponding native IPC and generic/provider fixture adapters remain registered
compatibility surface. They are not the new authorized in-app Web Cinema. Do
not mistake a registered route, a companion synthetic test, or a browser
capability for production-safe in-app access to a subscription. **M39-F01 (M40A open):** the inventory line for `launch_generic_link` reports
zero wrapper occurrences; its implementation in `lib.rs` is still registered
and lacks a main-window label or a distinct explicit user-action receipt.
`generic_link_accepts_url` checks syntactic host shape, not vetted DNS or
redirect/address isolation. The default Tauri capability is only the local
main window and its CSP does not load a remote provider into that shell, but
this is not proof that an arbitrary compromised/untrusted invocation is
impossible. Establish actual compatibility audience or remove/safely retire
this path during M40A; no protected-provider or network-isolation claim. No old
compatibility routes, wire envelopes, history fields or user-facing features
were deleted simply to reduce lines or process counts.

## Actual evolution

Before:

```text
desktop and phone command → mutable AppRuntimeState / LocalSyncCoordinator
     create / join / leave each cancel their own list of handles
     host callback and guest workers re-read CURRENT state after waits
     local track read → another independent current player lookup
     quality context → full snapshot clone → multiple lock epochs
     completed/on-demand idle cache → generic elapsed-bytes watchdog
     guest tombstones filtered before sending → storage mirrors disagree
RoomPlayback still one authority, but retirement and observations were not
uniformly bound to its room/source identity.
```

After:

```text
React / scoped phone commands                 authenticated QUIC callback
             │                                        │
             └──────────────────┬─────────────────────┘
                                ▼
                  AppRuntimeState + LocalSyncCoordinator
                    (one room FSM; one RoomPlayback)
                 generation ────── source handle ── transport identity
                  │                │                  │
      room_lifecycle          media_owner         guest_workers
      retire all owned        native operations   event/calibration/
      worker slots + adapter  same handle/readback heartbeat/buffer
      EndedRoom capture       quality context     bounded timer RPC
      release locks before    no full clone       stale reply discard
      close/browser/DB               │                  │
                  │                  ▼                  ▼
                  │            native libmpv      authenticated QUIC
                  │                OR official YouTube/authorized route
                  │
                  ├─ cached media/range/demand watchdog → one source
                  └─ SQLite history + retained cache choice, scope recheck

Independent communication: call/mesh and chat stay with the room; local duck
volume is a single coalesced slot on the already-running native poller.
Provider-owned browser/phone server/scheduler have separate intended lifetimes.
```

Target, incremental only:

```text
one process: room FSM + coordinator + RoomPlayback receipts
  ├── lifetime/transport/source ownership and cancellation (current)
  ├── source-scoped effects, one native handle and truthful acknowledgements
  │       (continue moving slow native/render handoff operations out of
  │        global mutex with explicit OS surface lifetime proof)
  ├── room-scoped communication and membership; bounded queues (current)
  └── separate persistence jobs with one transaction and owner-checked mirror
          (watchlist/history covered; remaining schedule/identity paths listed)
No microservice, rented relay, alternate player, browser isolation claim,
protocol fork or extra process needed for this target.
```

## Actual issues and repairs

1. The three repeated room teardown paths missed active playback adapter,
   persisted call/track/media readiness, host sender and old room-local social
   state. Central retirement/reset covers those, previous client and workers.
   Explicit pre-room chooser preparation intentionally survives; a broad test
   caught two regressions where clearing it lost the real approved selection.
   Both were repaired and their original assertions retained.
2. A host RoomClosed message used to change the screen without releasing the
   guest client/decoder/timers. The actual host close is now the same ended
   retirement boundary, with source-specific cache retention and local history.
3. Old host callbacks could populate a new roster/clock. Old guest events only
   scoped a subset of types. A lifecycle-only gate protects synchronous
   multi-step dispatch, while every production guest listener carries the
   authenticated transport and generation. No awaited network work holds this
   gate or the global shared state mutex; teardown closes blocking resources
   after both are released. Host auth callbacks accept only currently seated
   peers; stale disconnected projections are retired at the design maximum.
4. Native track selection previously used independent player lookups for
   enumeration, property write and readback; an old decoder's reply could be
   cached on a new movie. Native local operations bind one handle and reject
   late readback, never write to a newly installed handle. The advanced
   context derives current role/source/lifecycle jointly, reads optional
   height/drop evidence outside the room mutex and discards stale samples.
5. Guest clock/heartbeat/buffer/event workers used unowned current-client
   lookups, and the buffer poll held global state while waiting on decoder.
   Install one owned set; bounded application RPC deadlines and single
   in-flight periodic status send; no asynchronous request fan-out on every
   tick. Reconnect failure/cleanup verifies owner and cannot clear a new
   room's worker or update its diagnostics.
6. The old stall watchdog equated constant byte count with failure even for a
   fully cached movie or a legitimately idle sparse cache. It now monitors
   incomplete cache with actual pending demand (including in-flight) and
   a playback shortage, captures exact cache/room owner, and resets timing on
   progress/idle. Stage full-source hashing no longer holds the room mutex.
7. Every call state update rewrote movie volume under the global state+decoder
   lock. The current native poll consumes the latest target once per cycle;
   capture/call UI, quality reads and chat no longer wait on a busy decoder
   via that path. The poll still uses the same native player and volume
   preference, and mic-off restores full volume without resuming playback.
8. Guest watchlist tombstones were discarded before transport; received
   frames suppressed DB failures and could display a partial merge. Transmit
   bounded batches including tombstones, merge each received frame in a
   single SQLite transaction, guard against stale LWW writes and report
   failure without replacing the current mirror. Continue Watching refuses
   an older retirement record overtaking a newer one.
9. Legacy broad tests exposed four already-failing M38 assertions: synthetic
   positive play control without genuine player/readiness evidence, two
   superseded Ready diagnostic strings, and the direct identity v5 HLS
   expectation. Exact archived M38 binary reproduced all four; modernized
   tests retain the negative controls (including unknown v6 and forged
   media/session mismatch). The minified UI route matrix similarly expected
   HLS refusal before approved HLS; now asserts clear-HLS route plus DASH
   refusal without contacting external origins.

10. Full native regression found a real short-clip local-cache gap: the
    confirmed complete-tail rule covered decoder-reported headroom, but not
    the sparse-cache fallback. The deployed readiness proof therefore
    correctly refused a verified real three-second clip when its actual
    remaining duration was below the five-second threshold. The fix binds a
    complete-tail exception to the exact fully verified transfer, a known
    positive remaining native timeline, and an embedded non-stalled decoder;
    partial, wrong-source, unattached, unknown-duration, zero, seek/error/
    buffering/EOF cases remain ineligible. The player poll and the periodic
    guest buffer RPC now obtain the same real observation (decoder evidence
    first, cache estimate otherwise) outside the state lock. A short-tail
    eligibility change also refreshes existing readiness even below five
    seconds. This does not treat an approximate partial-cache byte ratio as
    proof of a complete playable tail.
11. The old M2 transport test wrote literal dummy MP4 bytes and injected a
    one-off fictional 8s buffer report; four readiness/seek checks depended
    on racing the native poll. The old reaction test invoked a synchronous
    phone HTTP wrapper inside Tokio and used an unsupported reaction token,
    so even its count-only assertion had no real successful admission. The
    corrected positive protocol fixture is explicit: actual authenticated
    QUIC, guest transfer and one room authority, with a deterministic
    headless LocalPlayer and 8s observed headroom. Only the debug/test Rust
    seam accepts a prepared headless loopback guest; no release or IPC
    entrypoint. It is not a real decoder test. The reaction now proves both
    legitimate admits and rate-limit rejection plus an invalid token
    refusal through the actual async desktop API. The real three-second
    episode test uses its verified cache and native timeline without fake
    8s reports, and requires automatic episode advance without manually
    making the next guest ready. Preserve earlier failing receipts;
    verification of these repairs is a separate exact gate.

12. The first real short-cache episode rerun then proved that the old
    source transition kept stale per-seat media-ready/ballot/transfer
    projections and announced the next title before its staged source
    became available. Retiring the exact episode now withdraws the served
    original/prepared rendition, retires cache/player/worker/rendition
    epochs, clears only media-specific readiness (authenticated room,
    peer connections, chat/call and local preferences are preserved), and
    freezes peers while staging. The old host-self buffer event sequence is
    fenced off from the replacement. A queued guest load captures the exact
    accepted launch; a newer launch immediately invalidates its older stage.
    Only a successfully opened and published host manifest is announced.
    The additive, optional content-only `canonicalMedia` on
    `EpisodeSourceIdentity` carries the exact media ID, full digest and
    byte count (not the private source path). The named authenticated
    manifest must validate and match all three before opening a guest
    stage. Old wire messages deserialize but new receivers explicitly hold
    a missing binding instead of asking for an unqualified current file.
    Older receivers ignore the additive field; a mismatched source still
    cannot satisfy the existing source-bound readiness ballot on a new host.
    Do not claim full old-peer positive acceptance. The real regression
    uses three distinct valid silent MP4 byte identities and asserts both
    decoders use the named first and second episode.
13. A genuine finished episode necessarily has no remaining buffer, so an
    old-source readiness vote cannot be a prerequisite to *staging* its
    next source. Only real native COMPLETED + the exact current episode in
    an ENDED room can stage without the old vote. An unready paused room
    remains held. Actual new-source Play always requires its own genuine
    fresh verified readiness. The real regression requires the second
    episode to play without additional manual Ready or injected buffer.
14. A real two-player rendition regression proved M36's exact sourced
    Ready could fail in the window after a new player/manifest snapshot was
    published but before the applied-switch record was written in a
    subsequent lock. Publish the exact verified preflighted rendition's
    applied-source record atomically with the sole native player. The
    post-publication commit acknowledgement is still independently scoped
    and required by the host's existing gate; no receipt or readiness is
    fabricated. The real test checks identical host/guest source keys,
    actual eligible cached/decoder headroom, confirmed Ready, resumed
    advancing timelines, fallback and reconnect.

## Bounded work and recovery

Room broadcast channel 256; playback pending receipts 32 and recorded events
64; chat and reaction display 200 each; recent message identifiers 800;
call signal display 256; quality ring 64; demand queue 1024 plus single active
fetch; live QUIC guests at most 5, disconnected projection at that bound; native
volume one target; provider selection, heartbeat, calibration and periodic
buffer workers one each per authenticated connection. Exact HLS source has its
own earlier documented byte/object/time limits. Continue Watching at most
12 retained sessions. The mobile pairing listener, local identity, settings
and scheduling service are process-owned, not accidentally retired with
Cinema. Existing wire version/replay/receipt invariants are unchanged.

| Failure | Intended product response / preserved functionality |
|---|---|
| Decoder or renderer unavailable, source changes | Honest native error/strict pause, reopen & fresh readiness; never fabricate progress. Current adapter and exact source scopes retire stale effects. Movie failure does not clear call/chat. |
| Network/audio/video data stall | Observe authenticated transport failure and retry with bounded backoff; fresh clock/readiness; native transfer stalls only with actual demand shortage. Never auto-resume a strict-sync recovery. |
| Direct/HLS origin expiry or identity mismatch | Existing guarded source lease/identity checks report error, require explicit supported source/consent; no raw URL or nested transport fallback. |
| Call failure/permission revoked | Per-member call degraded/off; native adapter retained; independent call volume request cannot pause or switch the movie. |
| Storage failure | Watchlist merge rolls back the whole incoming frame; error uses existing MP-STORE-001; local verified media/room are not destroyed. Cache write retries preserve verified bytes and report interruption after bounded budget. |
| External provider/API unavailable | No dependency of local media identity, cache, native decoder or room authority on catalog availability. Authorization remains explicit; no misleading new provider play route. |

## Performance and verification

Use the exact M38 baseline binary archived on T7 and identical existing
authorized synthetic media. One Apple Silicon 8 GB Mac, loopback, no physical
camera or visible windows. Snapshot cost probe is a same-process microbenchmark
of the expensive full-snapshot component of old advanced context, not a claim
that all UI performance improved by that percentage. Actual measurements
and final gate counts are appended below only after final exact source checks.

| Exact M38 baseline | Measured |
|---|---:|
| Constructor+isolated SQLite cold/warm | 36.70 / 1.90 ms |
| 8 real room create/join/release median | 1.76 / 11.89 / 313.65 ms |
| Full bounded chat snapshot JSON | 95,396 bytes; build 0.021 ms; JSON 2.364 ms |
| Paused real headless CALayer/native | 0.36% one core; 76.5→76.5 MiB; 496 polls, 2 frames |
| 640×360 30 fps clip, 8s | 594 ms startup; 19% core; 81 MiB RSS; 30.0 steady fps; zero steady drops |
| 60s real native decode soak | +3 MiB quarter-median RSS, 19% core, 29.9 steady fps, zero steady drops |
| QUIC loopback 1/4/16 MiB | 358/330/341 Mbps |
| Idle/overlap median RTT, reconnect p50/max | 244/15,856 µs; 7/13 ms |

Same-process bounded-history context comparison: 91,998 µs/2,000 full snapshot
constructions vs 624 µs/2,000 new context constructions (about 99.3% less
than the old snapshot component alone, measured before the final formatting
and timer changes; final exact repetition in evidence). A parked old
decoder test observes a call mic action plus context without waiting on it,
and the selection rejects a replacement after its valid old read.

The ordinary local/direct host formerly emitted another full snapshot every
2s from the inactive provider poll (30/min); now it does not. A negotiated
local/direct guest still checks authoritative provider selection every 2s for
compatibility, but no longer requests a generic source that its route cannot
use (nominal 60→30 RPCs/min for those two requests, a code-derived cadence
not a measured WAN rate). Real QUIC throughput and request RTT are measured
separately. Heartbeat, clock probe and buffer status remain independent of
media downloads but each periodic request has a bounded deadline.

## Residual critical sections and physical gates

The architecture is deliberately incremental. Native attach/detach must keep
the target OS view alive while libmpv changes its render context; the canonical
native command dispatch also still executes synchronously under a short-lived
room state transaction. Changing this to asynchronous native receipts across
AppKit/HWND requires dedicated handle-lifetime and two-platform testing rather
than a blind rewrite. Some existing identity/schedule SQLite and final cache
publish/metadata commits still run in state critical sections; this batch moves
long hashing, retirement, watchlist/social merge and player observation out,
not a claim that every remaining I/O site is eliminated. The social multi-table
merge still uses its current read/replace storage API; watchlist transaction is
new. The old browser route is the unresolved M39-F01 registered compatibility
surface; its current audience and untrusted invocation boundary still need
proof, and it is not a strict network-isolated Web Cinema. Native app startup, high-resolution
1080p/4K extended endurance, genuine camera/microphone acquisition, Bluetooth
and external monitor/audio, physical Windows and WAN/tailnet behavior remain
outside this local acceptance. The 60s soak is not multi-hour proof. The native
decoder process, OS surface binding, single local SQLite file, SSD, host's
available source and peer connectivity remain single points of failure. No
public release GO and no claim of full original M37B/C.

## Final exact-source gate (2026-12-24 IST)

All production/test edits were frozen for this final run; only this report was
updated afterward. The exact native build and all ordinary applicable tests
passed. Earlier failed attempts and their reasons are retained independently in
the evidence directory rather than overwritten.

| Paired local measurement | M38 | M39 |
|---|---:|---:|
| Constructor+isolated SQLite cold / warm | 36.70 / 1.90 ms | 21.09 / 1.30 ms |
| 8 actual create / join / release median | 1.76 / 11.89 / 313.65 ms | 3.13 / 12.79 / 309.77 ms |
| Bounded snapshot JSON bytes; build / serialize | 95,396; .021 / 2.364 ms | 95,373; .019 / 2.489 ms |
| Advanced context full-snapshot component versus new coherent context, 2,000 calls | 96,824 µs | 649 µs |
| Fair adjacent isolated native cold first frame / attach | 352 / 344 ms | 344 / 335 ms |
| Fair adjacent peak RSS / median RSS | 82 / 81 MiB | 81 / 81 MiB |
| Fair adjacent steady fps / steady drops / decoder drops | 30.0 / 0 / 0 | 30.0 / 0 / 0 |
| Fair adjacent active sampled CPU (% one core) | 22 | 34 |
| Fair adjacent render / display mean | 3,181 / 143 µs | 4,414 / 177 µs |
| Fair adjacent paused CPU (% one core); delivered frames | .74; 2 | .74; 2 |
| Fair adjacent paused RSS | 77.2→78.1 MiB | 77.1→78.0 MiB |
| Real 60s decode soak, quarter-median memory change | +3 MiB | −18 MiB (81→63); peak 82 MiB |
| Real 60s soak, steady fps / steady drops / decoder drops | 29.9 / 0 / 0 | 29.9 / 0 / 0 |
| QUIC loopback 1 / 4 / 16 MiB | 358 / 330 / 341 Mbps | 431 / 448 / 552 Mbps |
| QUIC idle / overlap RTT medians; reconnect p50 / max | 244 / 15,856 µs; 7 / 13 ms | 217 / 35,925 µs; 11 / 13 ms |

The context optimization reduces the old full-snapshot component alone by
about 99.33%; a call decision plus context completes in .022 ms while an old
decoder query is deliberately parked, with no write to its replacement.
The active CPU sample and frame processing, overlap latency and room creation
are not improvements. Overlap probe counts differ (32 vs 9); this is a
local-load observation, not a WAN performance guarantee.

### Cold gate: explain, preserve, reproduce

Running the fresh test executable from the original Cargo debug/deps
directory containing 305,885 entries failed the unchanged 3s cold-start
budget repeatedly (20.176, 21.154, 21.086s; soak 20.742s). The archived
baseline from its small directory took 455ms in the adjacent control.
A native sample captured 61 AppKit/LaunchServices resource-enumeration
stacks on the blocked mpv initialization path (AppHub, TouchBar, NSImage,
CFBundleCopyFindResources, readdir/getdirentries64). The libmpv constructor,
native renderer and performance test itself were byte-for-byte unchanged in
source since M38. The raw-path runs are failures, not discarded successes.

The controlled comparison APFS-cloned each exact compiled performance test
binary into the same new directory containing only those two binaries;
both clones were checked with cmp and SHA-256 against their originals.
Use the identical staged libmpv, fixture, working directory, temp policy,
environment and fresh process; do not change the assertions or the budget.
Use cargo test --no-run --offline --locked to obtain the exact executable,
clone/cmp the executable into this small directory, set the existing
MP_PERF_MEDIA synthetic fixture and invoke it directly with
--exact plays_representative_media_within_budget. For the duration gate,
use the same fixture/env and --ignored --exact sustained_playback_is_bounded.
Evidence includes the exact invocation in native-small-equal-comparison.py.
Both cold, both idle and final 60-second soak exit 0 (5/5); memory pressure
was 55% free on both adjacent cold trials. Archived M38 binary SHA-256
71627bac9d1c2b1192346544d544892c6bf275e5118522b2e93caf9baf018808, final
candidate 213e22370431e584eaf7a3ab543b7df7ea5887f22f7ecf2168670e17ee3622ff.
The exact final candidate soak started in 345ms, delivered 29.9fps with zero
steady/decoder drops, sampled 32% of one core, and had one loop restart.
This is a measured debug-path artifact and corrected comparable placement,
not a claimed fix to the native app or evidence for packaged-app cold start.

### Regression and isolation receipts

* Ordinary native matrix: 1,654 passed, zero failed, 21 explicit ignores
  and six filters (including actual-tailnet targets; not silently reclassified
  as passes); unit binary 1,521 passed. 29 real M2 transport/control regressions,
  M3/M4, exact two-person (11), real range/render/audio/EOF, genuine three-source
  episode and real two-player rendition/Ready/reconnect all passed. The
  episode (52.52s) and rendition (48.53s) tests decode actual permitted silent
  clips, independently matching source identities. M2 alone uses an explicit
  test-only deterministic buffered player after actual verified transport;
  not evidence of real decoding. All-target/all-feature strict Clippy passed;
  doctests exited successfully with zero cases. Build had a known duplicate
  embedded Info.plist warning in the unused probe example; it was not run.
* Actual 60.61s random-range soak: 430 verified requests, 14,090,240 bytes;
  12 FDs and 6,295,552 sparse allocated bytes constant over seven samples;
  RSS 26,869,760→28,393,472 bytes then plateau. Earlier M36B 60.51s result
  was 455 requests, 14,909,440 bytes with same stable descriptor bound.
* Frontend: 936/936 tests in 88 files, strict TypeScript and ESLint, compiled
  production Vite budget JS 778,111/778,240 B, CSS 163,667/163,840 B,
  media 40,404/131,072 B; standard >500k chunk warning retained. 18 Paste Link
  cases, 50 provider workflows, 38 real compiled UI scenes and 16 minified
  link journeys. Managed headless Chrome 160: 304 visual cases and 76 PNGs;
  an initial screenshot timeout is retained, isolated retry passes. 638
  indexed controls, 134 reachable modules, 189 registered IPC commands,
  zero missing bare IPC. No visible window or owner browser.
* Real headless synthetic WebRTC RTP in both directions; capture denied/ended,
  Privacy receive-only and Ghost tile; call survived READY/CINEMA, buffering,
  Pause, replacement and lobby with one audio track/RTCPeerConnection and two
  explicit acquisitions each. No physical hardware, real owner capture or live
  provider subscription certification.

Evidence: isolated T7 checks m39/complete-final-matrix.json and
complete-final-supervisor.*, complete-final-clippy.*, complete-final-context-profile.*,
complete-final-a2_runtime_profile.*, complete-final-*-test logs, exact-visual*,
final-compiled-ui2.*, native-small-equal-comparison.json, native-small-*.log,
native-small-binary-identities.sha256, adjacent-live-candidate-sample.txt.
No release, owner-main mutation, installed app change or source push.

Result: applicable local engineering scope is verified. Original M39
unqualified acceptance remains conditional on the explicitly documented
remaining critical sections and unavailable platform/packaged/WAN/endurance
gates; M39-F01 remains an open independent audit item. M37B/C full remote
browser is still HOLD. Do not infer a public-release or protected-provider GO.
