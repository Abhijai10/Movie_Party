# Movie Party — M16B threat model and residual-risk register

Scope: the application as it stands on `integration/m0a-baseline` after M0–M16A,
with emphasis on surfaces added after M11 (group QUIC, phone remote, companion
bridge, social sync). It records what was audited, what was reproduced, what was
fixed, and what remains accepted.

## Assets

| Asset | Where it lives |
|---|---|
| Room media files and playback authority | host filesystem, `src-tauri/src/media`, playback coordinator |
| Room invitation secret (room id + join secret) | `movieparty://` link, `src-tauri/src/room/invite.rs`, 24 h TTL |
| Device identity key (Ed25519) | OS key store through `src-tauri/src/identity` |
| Social data: watch history, viewing stats, recommendations, episode playlists | per-device SQLite, `src-tauri/src/social` |
| Chat messages and call-signalling payloads | room bus, `src-tauri/src/network/quic.rs`, `src-tauri/src/call` |
| Phone bearer token and capability mask | desktop SQLite `mobile_devices`, phone `localStorage` |
| Companion pairing secret and the shared MAC key | OS key store + extension storage, `src-tauri/src/companion` |
| Build artifacts and dependency tree | CI, `Cargo.lock`, `pnpm-lock.yaml` |

## Trust boundaries

- **T1 — tailnet peers (QUIC).** Only devices holding the invitation and a device
  key may join; the host is the authority for room state, episodes and media.
- **T2 — phone remote (HTTP over the tailnet).** A paired phone is a subordinate
  of the desktop user; its capability mask narrows what it may ask for.
- **T3 — browser bridge (native messaging + loopback companion).** The extension
  is untrusted input; every frame is signed and sequence-bound.
- **T4 — local OS/user account.** Out of scope as an attacker model: code running
  as the user can read the database directly.
- **T5 — release supply chain.** Dependencies and artifacts must be pinned.
- **T6 — third-party content.** Provider pages are never trusted; no credentials
  are extracted and no DRM/security control is bypassed.

## Entry points, threats and controls

| Surface | STRIDE | Control (verified in code and tests) |
|---|---|---|
| QUIC `HelloAuth` | Spoofing, Replay | Ed25519 signature over the room challenge; `AuthReplayGuard` spends `device_id:nonce` for the invite lifetime; session generation and room id checked before any event is applied (`network/quic.rs`, `validate_handshake`, `validate_provider_sequence`) |
| QUIC event bus | Spoofing, Information disclosure | Events are forwarded only after authentication; playback/provider/chat frames are bound to the sender seat and monotonic sequence (`handle_request`); an unauthenticated peer receives nothing (`an_unauthenticated_peer_never_receives_room_events`) |
| QUIC connections | DoS | `MAX_CONCURRENT_CONNECTIONS = MAX_GUESTS + 8`, 10 s `AUTH_DEADLINE`, removed members are refused for the life of the room (`remove_member`) |
| Media transfer | Tampering | Per-chunk BLAKE3 plus whole-file verification against the manifest (MP-054) |
| Phone pairing | Spoofing, Brute force | Six-digit code, 5 attempts per code, 10 failures per peer per 60 s, code TTL, `MAX_DEVICES = 8` |
| Phone requests | Elevation, Information disclosure | Bearer token hashed at rest (SHA-256), capability mask honoured per command, room-state commands refused without a room; the device row and the room generation are re-read immediately before the side effect, so a command in flight cannot spend access that was withdrawn (MP-083) |
| Phone HTTP parser | DoS | 8 KiB head + 16 KiB body caps, whole-request deadline, bounded worker pool (MP-075) |
| Phone reachability | Spoofing (DNS rebinding), CSRF | `Host` must be the bound tailnet address or loopback and any `Origin` must match it (MP-076) |
| Companion frames | Spoofing, Replay, Tampering | Full-payload MAC bound to kind + sequence, persisted sequence with worker-suspension recovery, 32 KiB frame cap, protocol v2 gate, tab binding, 4 s command TTL, four constrained capabilities |
| Social sync | Spoofing (forged ownership), Information disclosure | The host accepts only records the authenticated sender owns (MP-072); a guest remains subject to its own share policy |
| Episode control | Elevation | Only the host's `EpisodeAdvance` is applied (MP-073) |
| Supply chain | Tampering | Pinned locks; `pnpm audit` and `cargo audit` clean; release checksums are pinned |

## Confirmed defects (reproduced, fixed, regression-tested)

| ID | Sev | Defect | Test that pins it |
|---|---|---|---|
| MP-072 | High | The host merged a guest's `SocialSync` verbatim: a guest could store history rows attributed to a third device and tombstones that overwrite another participant's rows — forged provenance and one participant's consent authorising another's data | `app_runtime::m13_group_runtime::host_drops_social_records_a_guest_cannot_own` |
| MP-073 | High | Any authenticated guest's `EpisodeAdvance` was applied by every participant (the branch never checked the sender), letting a guest move the room | `app_runtime::m13_group_runtime::a_guest_cannot_advance_the_episode` |
| MP-074 | High | The phone token never expired at authentication; idle devices were purged only when the server started, so a lost phone kept access while the desktop ran | `app_runtime::mobile::tests::a_phone_idle_past_the_window_is_refused_and_forgotten` |
| MP-075 | Medium | The phone server answered serially and each socket read restarted its timeout: one silent or trickling client held the listener indefinitely | `a_silent_client_does_not_hold_the_listener`, `a_trickling_client_is_cut_off_at_the_deadline` |
| MP-076 | Medium | The phone server answered any `Host`/`Origin`: after a DNS rebind a foreign page could act same-origin, and any site on the phone could post pairing attempts | `a_rebound_host_or_foreign_origin_is_refused` |
| MP-083 | Low | A phone command was authorized once, from the device row read when the request arrived, and applied after the body was parsed: a capability narrowed, a device revoked or a room ended in that window was still charged by the request already in flight | `a_capability_withdrawn_mid_command_applies_nothing`, `a_revoked_device_cannot_finish_a_command_it_started`, `a_command_that_outlives_its_room_applies_nothing`, `a_transport_command_from_a_finished_room_leaves_the_runtime_untouched`, `a_revocation_that_lands_after_the_recheck_applies_nothing`, `a_capability_narrowed_after_the_recheck_applies_nothing`, `a_room_that_ends_after_the_authorization_check_refuses_the_effect`, `a_watchlist_tick_is_not_refused_because_the_room_ended` |
| MP-051a | Low | `curve25519-dalek 4.1.3` (RUSTSEC-2026-0620, AVX-512 backend) | `cargo audit` clean after `ed25519-dalek 3.0.0` → `curve25519-dalek 5.1.0` |

## Residual-risk register

Accepted, with the reason and what would reopen it.

| Ref | Sev | Risk | Why accepted | Revisit when |
|---|---|---|---|---|
| R-01 | Low | The companion listener is still serial with per-read timeouts; a local process could hold it | Loopback only, one consumer (the extension), and the same-user attacker model already owns the database | the bridge must serve more than one client |
| R-02 | Low | Watchlist entries still merge with a peer-supplied `added_by_device_id` | Response list is room-scoped and carries no private history; impact is a wrong attribution on a shared list | watchlists become private or leave the room |
| R-03 | Low | The phone page keeps its bearer token in `localStorage`. ~~and shows the room invite code~~ (M20A stopped shipping `inviteCode` to a paired phone — `src-tauri/src/app_runtime/mobile.rs` asserts it is absent from `/api/state` and from the pairing response; M21B re-audit confirmed the token remains the only credential in page storage) | Phone is the owner's paired device; token is bounded by tailnet address, regenerable, and now expires after 30 idle days | phone page is exposed beyond the tailnet |
| R-04 | Low | **Closed.** The recheck and the side effect took the runtime lock separately, so a revocation or a room end landing in the interval still applied one pending command | Closed by the commit gate: a command now holds `AppRuntime::mobile_commit_gate` from the grant check to the end of its effect, and every path that changes a grant (`mobile_revoke_device`, `mobile_set_device_capabilities`, the idle-expiry delete, `accept_pairing`) holds the same gate while it bumps that device's epoch. A command whose epoch moved refuses with `MP-MOB-006`/`MP-MOB-007`; the room half is re-checked inside the effect's own lock (`take_stale_room`), so a room that ended between the gate and the effect applies nothing (`MP-MOB-009`). The gate is never held while the runtime lock is held, so it cannot invert that order, and it is not held over IO, so a revoke's SQLite delete runs after the gate is released | a phone action grows into a multi-step effect that must be atomic with a grant change across more than one critical section, or the gate is ever taken while the runtime lock is held |
| R-08 | Low | A grant is bumped in memory before its durable write, so a command that completes while a revoke or a narrowing is still mid-flight may still apply | The linearization point is the desktop action's return: once `mobile_revoke_device` or `mobile_set_device_capabilities` has returned, nothing further can apply. Holding the gate across that SQLite write would close the last milliseconds at the cost of holding a lock over IO, which the design forbids | the revoke UI shows completion before the function returns, or the durable write becomes slow enough to matter |
| R-05 | Low | Guest↔guest call-signal addressing is allowed within the room | Both ends are authenticated room members; no bypass of host authority was found | signalling gains privileged actions |
| R-06 | Low | `MP-052` history blobs (an old session transcript with an expired invite link) remain in Git history | Rewriting history needs the owner's decision and is not done unilaterally | owner approves a rewrite |
| R-07 | Low | `pnpm audit`/`cargo audit` reflect the advisory DB at audit time | Advice is point-in-time; locks are pinned | release cut |

## Acceptance evidence — phone command lifecycle (MP-083, closes R-04's mid-frame case)

Both requested transitions are driven deterministically in
`app_runtime::mobile::tests`, in process: the device row is written straight into
the in-memory database and the token exists only inside the test binary. No
socket, no live device, no real credential. The room is identified by
`session_generation`, which `start_room`/`leave_party` bump, so "the room
changed" is a value comparison rather than a race.

- `an_authorized_command_still_applies_through_the_real_path` — a chat command
  through the production `command_from_mobile` returns 200 and reaches the room:
  the recheck does not refuse ordinary authorized work.
- `a_capability_withdrawn_mid_command_applies_nothing` — authorized, capability
  narrowed, then dispatched: `MP-MOB-007`, the room stays empty; re-granting makes
  the same request succeed.
- `a_revoked_device_cannot_finish_a_command_it_started` — authorized, device
  deleted, then dispatched: `MP-MOB-006`, the room stays empty.
- `a_command_that_outlives_its_room_applies_nothing` — authorized, `leave_party()`
  moves the generation, then dispatched: `MP-MOB-009` "The room changed before
  this command was applied." and nothing is written into the ended room; the next
  command, stamped with the current room, succeeds.
- `a_transport_command_from_a_finished_room_leaves_the_runtime_untouched` — a seek
  from the ended room leaves position, error and pending operation unchanged, so
  the runtime never saw it.

The four lifecycle tests fail when the recheck is removed (checked by disabling
it for one run and restoring it), so they pin the behaviour instead of the happy
path. They cover a change that lands *before* dispatch.

## Acceptance evidence — the commit window (closes R-04)

The interval these tests target is the one after the recheck has read the device
row from SQLite and before the effect runs. Two `#[cfg(test)]` seams land a
desktop action in it: `COMMIT_HOOK` runs after the recheck and before the commit
gate, and `ROOM_HOOK` runs with the gate held and the grant verified, before the
effect. Neither exists outside a test build.

- `a_revocation_that_lands_after_the_recheck_applies_nothing` — revoked in the
  window: `MP-MOB-006`, nothing in the room; a different phone that is still
  paired sends through `command_from_mobile` and lands.
- `a_capability_narrowed_after_the_recheck_applies_nothing` —
  `MP-MOB-007`, room empty; re-granting makes the same request succeed.
- `a_room_that_ends_after_the_authorization_check_refuses_the_effect` —
  `leave_party()` after the grant was verified: `MP-MOB-009` and nothing written;
  the gate is released afterwards, so the refusal does not wedge the next command.
- `a_watchlist_tick_is_not_refused_because_the_room_ended` — the room-exempt
  action still reaches its own validation (`MP-WATCH-008 unknown entry`), so the
  room half does not gate it.

With `authorization.verify` and `take_stale_room` both disabled for one run, the
three gate tests fail and the watchlist test still passes; both guards were then
restored. What remains is `R-08`: a grant is bumped in memory before its durable
write, so a command completing while a revoke is still mid-flight can apply —
bounded by the revoke's own return, which is the point after which nothing does.

## Verification for this audit

- `cargo +1.98.0 fmt --all -- --check` and
  `cargo +1.98.0 clippy --all-targets --all-features --offline -- -D warnings` — clean.
- `cargo test --lib --offline -- --test-threads=1` — see the batch report for the count.
- `npx vitest run`, `npx tsc --noEmit`, `npx eslint . --max-warnings=0`, `npm run build`.
- `pnpm audit --prod` and `pnpm audit` — no known vulnerabilities.
- `cargo audit --file Cargo.lock` — no vulnerabilities (12 yanked-crate warnings remain).
- `gitleaks detect` over a `git archive` of the tracked tree — 8 hits, all
  deliberately fake test vectors in `room/invite.rs` and
  `extension/test-vectors/companion-signing.json`; no credential. A full-tree
  scan also hits compiled artifacts under `target/`, which are not source.

## M23B — friendship acknowledgement, identity binding, social relay

Re-audited at `940b055` (96 commits after the audited `4ff3b79`). Three confirmed
defects were reproduced on local code and fixed; the full analysis is in
`docs/M23B_REPORT.md`.

| Surface | STRIDE | Control (verified in code and tests) |
|---|---|---|
| Friendship acknowledgement (recipient) | Tampering, Elevation, Repudiation | One transactional decision bound to the open `RECEIVED` invitation, this device, this public key and the permitted trust states; `BLOCKED`/`REMOVED` outrank a late acceptance; zero affected rows is never reported as a friendship (`RecordFriendAcceptanceAck` → `RecipientAck`) |
| Friendship acceptance (issuer) | Spoofing | A peer name bound to one device id stays bound to it; a differing key is `IdentityConflict`, and the upsert can only fill a null pin (`COALESCE`); a recipient-specific invitation cannot be spent by another device |
| Friend exchange transport | Spoofing (on-path) | Self-signed TLS inside WireGuard, accepted as a documented alternative to pinned TLS: endpoint authenticity is the tailnet's, trust is the signed nonce-bound envelope, replay is closed by the one-shot nonce and expiry. Residual: an on-path tailnet peer can read a frame, cannot forge one |
| Social relay (host) | Information disclosure, Elevation | Outgoing frames carry only rows the sender owns (`prepare_for_sharing(owner, …)`) plus the frames each guest declared *in this room* (`peer_social`, cleared with the room); rows from an earlier room are not retransmitted, so B's consent cannot stand in for A's |
| Social merge (host, guest) | Tampering, Denial of service | All four collections are read with `?` and written in one transaction; a read error is not an empty collection and a failed write is neither mirrored nor broadcast |
| Mobile grants | Elevation | Unchanged and re-verified (MP-083/M22 gates); the documented boundary — nothing protected starts after `mobile_revoke_device` returns — still holds |

Residual risks accepted in this batch: permissive TLS on the friendship channel
(endpoint identity rests on the tailnet, see above); the observed socket address
stored as a contact's `ip` is not cryptographically bound to the peer name and is
used only for reachability; a record already held by another device cannot be
recalled from it, and the protocol makes no remote-erasure claim.

## M27B — call capture, sender and peer-mesh lifecycle (2026-12-16)

Re-audited the live call path at `ee43073` (the M19C mesh in
`src/call/peerMesh.ts`, the single-pair `src/call/callSession.ts`, device
helpers and `CinemaView` wiring) plus the QUIC/call-signal boundary. Findings
and fixes are recorded in `docs/M27B_REPORT.md`.

| Surface | STRIDE | Control (verified in code and tests) |
|---|---|---|
| Camera/microphone capture ownership | Information disclosure (indicator left on), Elevation of capture | Capture generations in `peerMesh.ts`: a superseded, closed or aborted acquisition stops every returned track and never installs a stream or updates a sender; `CinemaView` passes an `AbortSignal` and aborts it on cleanup; `callSession.ts` attaches a replacement only after `replaceTrack` succeeds and rolls back a refused fresh track |
| Sender identity across release/re-enable | Tampering (silent loss of media) | Per-kind `RTCRtpSender` tracking: release detaches with `replaceTrack(null)`; re-enable re-attaches the fresh track to the same sender; a refused `replaceTrack` is `MP-CALL-017` with a safe diagnostic, never swallowed |
| Voice-only / privacy controls | Elevation (camera opened unasked) | `VOICE_ONLY` forces audio-only acquisition, strips any returned video track and ignores camera toggles; device swaps keep the call's mode |
| Peer-mesh signaling hygiene | Spoofing, Replay, Denial of service | Bounded dedupe on type+data, per-peer session retirement (`MAX_RETIRED_SESSIONS = 8`), generation metadata, stale-session rejection, same-timestamp signals both applied, bounded pre-reconcile buffer, RENEGOTIATE budget → `MP-CALL-013`, explicit `MP-CALL-018` |
| ICE / negotiation ordering | Tampering | Pre-remote-description ICE queue (`MAX_PENDING_CANDIDATES = 32`) flushed after `setRemoteDescription`; ICE rejections surface `MP-CALL-018` instead of being swallowed |
| QUIC call-signal sender authorization | Spoofing, Elevation | Unchanged and re-verified: `validate_authenticated_sequence` refuses a sender claim that differs from the authenticated device (`SENDER_MISMATCH`) and the `CallSignalLedger` refuses untargeted/unknown-target/stale answers |
| Rust/QUIC room events | Information disclosure | Unchanged and re-verified: an unauthenticated peer never receives room events |

Residual risk accepted in this batch: real-browser/real-device behavior is not
verified here (no installed browser launch and no physical two-device call on
this machine); the mesh semantics are pinned by synthetic WebRTC tests.
