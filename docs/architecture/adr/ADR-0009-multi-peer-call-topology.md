# ADR-0009 — Multi-peer call topology (M19C)

Status: Accepted (M19C)
Date: 2026-12-13
Related: ADR-0007 (call networking and ducking), ADR-0008 (group parties), ADR-0004 (Tailscale)

## Context

ADR-0008 widened the room to a star: one host, N-1 guests, host-authoritative
playback, host-served media, and **pairwise WebRTC audio with host-relayed
signalling** (decision 4). M13 delivered the signalling half: `CallSignal` is
addressed per pair in the transport and in Rust (`from_device_id` /
`to_device_id`; `submit_call_signal` refuses an untargeted group SDP with
`MP-CALL-016`, `src-tauri/src/app_runtime.rs:9211-9222`).

The frontend did not follow. `src/call/callSession.ts` holds **one**
`RTCPeerConnection` for "the call", and `CinemaView` fed it whichever signals
arrived. Consequences measured in M19C's audit:

- A three-person room could connect exactly two members; the third member's SDP
  had no connection that belonged to it.
- Nothing could route a signal by its sender, so a guest's answer could be
  applied to another guest's connection once one existed.
- Capture was acquired per session object, not per member, but the single-pair
  model made the difference invisible.
- Per-peer failure, per-peer stats and removal had no representation at all.

The request: independently identified connections and remote streams per
authorized member, shared capture, correct routing/dedupe/glare/stale handling,
per-pair failure, a usable group overlay, mute/camera/device/privacy applied to
every link, honest capacity gating, and the two-person experience unchanged.

## Requirements and constraints

| Concern | Requirement |
| --- | --- |
| Substrate | Tailscale only; no mandatory hosted TURN or signalling service |
| Reachability | ADR-0008 assumes guests reach the **host**; guest↔guest reachability is not assumed |
| Authority | Playback commits stay host-only (ADR-0006/0008) |
| Capacity | Host uplink is the binding cost; the call must not starve the movie |
| Two-person | Identical behaviour and copy for 1 host + 1 guest |
| Honesty | No advertised group size or video capability the build has not proven |

## Options considered

### A. Host relays call media (SFU-in-app)

The host terminates every guest's audio/video and forwards it.

- Best-fit topology for a star, but the app would have to decode and re-encode
  (or forward RTP at the packet level) for N-1 members — a media server inside a
  desktop app, with CPU cost on the same machine that is already serving the film.
- Host uplink becomes N × (sum of all cameras) — strictly worse than option C.

### B. Full mesh, guest ↔ guest

Every member connects to every other member.

- Removes the host as media bottleneck.
- Requires guest↔guest reachability, which ADR-0008 explicitly does not assume.
- Uplink grows as O(N²) across the party, and the weakest guest throttles the room.
- The manager work is the same as C, plus peer discovery and NAT reachability.

### C. ADR-0008 star signalling + pairwise direct media, one manager per pair (chosen)

The host holds one connection per guest; each guest holds one connection to its
host. Signalling is relayed by the host and addressed per pair. The session
manager is N-1 capable (it is the same code the host uses for each guest), but a
guest's roster only ever names the host, so the product topology stays a star.

- Host uplink for the call = N-1 × (host camera + host audio); each guest's
  uplink = its own camera + audio. A guest's camera is never forwarded onward.
- No new reachability requirement, no new infrastructure, no media server.
- Cost is that the host encodes/forwards N-1 copies of its camera; this is the
  riskiest assumption, measured via per-peer `outboundKbps` and
  `encodeUtilization` from `getStats`.

### D. Hosted SFU (LiveKit/mediasoup/VPS)

Rejected by ADR-0008 and by the request: mandatory hosted signalling/TURN and an
account in the data path.

## Decision

1. **A per-pair session manager** (`src/call/peerMesh.ts`) owns one
   `RTCPeerConnection`, one remote `MediaStream`, one exchange state and one
   generation counter per authorized member. `applySignal` takes the sender's
   device id, and only that member's connection is touched. A signal from a
   member that is not seated is dropped.
2. **Capture is shared.** `getUserMedia` runs once per mesh; the same track
   objects are added to every connection. Mute/camera-off toggles the track
   `enabled` flag and never renegotiates; device changes replace the track once
   across all connections.
3. **Offer direction is deterministic.** The host offers; if two guests ever
   share the host (a guest's roster does not, but the manager must not depend on
   that), the lexicographically smaller device id offers. Simultaneous offers are
   resolved by that rule, not by arrival order.
4. **Dedupe and staleness are per pair.** A repeated SDP (same payload) is
   applied once. Signals carry a per-sender monotonic `createdHostTimeUs`; work
   queued for an older generation of a pair is discarded when the generation
   advances, so a replaced connection can never be driven by a stale exchange.
5. **Failure is per pair.** One failed connection spends exactly one ICE restart;
   a second failure marks that pair `MP-CALL-013` and leaves every other pair
   connected. Removal closes exactly the removed member's connection.
6. **Leaving closes everything.** `close()` closes every connection and stops
   the shared capture exactly once.
7. **Video is capacity-gated, voice is not.** `callCapacityAdvice` compares the
   movie's reserved uplink per guest with the headroom and the encoder target;
   `VIDEO_VOICE` → camera allowed, `VOICE_ONLY` → camera off but audio stays,
   `UNAVAILABLE` → no call. An unmeasured host uses the conservative default and
   the overlay says so.

## Consequences

Positive: no new infrastructure; guest→host only; two-person path is the N=2 case
of the same manager; per-pair failure and removal are representable; host CPU and
uplink are observable per peer.

Negative: the host encodes N-1 camera streams on one machine; a guest never sees
another guest's video (by design, following ADR-0008); the call contends with
host-served movie chunks for the same uplink.

Neutral: `src/call/callSession.ts` remains as the single-pair implementation used
by its own tests; the product path is the mesh. It should be retired in a later
cleanup once no test depends on it.

## Failure modes

| Failure | Behaviour |
| --- | --- |
| One pair's ICE fails | One restart, then that pair fails with `MP-CALL-013`; movie and other pairs continue |
| Duplicate offer/answer | Applied once |
| Stale generation event | Dropped by the per-pair queue before it can touch the new connection |
| Member removed mid-call | That pair's connection closes; the roster reconcile leaves the rest untouched |
| Guest camera denied | That member's video off, audio unaffected (`MP-CALL-011/012`) |
| Host uplink too small for video | Camera off for everyone, voice retained, note names the estimate |
| Host leaves | Party ends with the explicit `RoomClosed` notice (ADR-0008, handover deferred) |

## Protocol / database / security impact

None on the wire beyond the fields M13 already added (`from_device_id`,
`to_device_id`); no schema change. No credential or file access is added. A
malicious member can still send a validly addressed signal to the host, which is
the same trust boundary as ADR-0008.

## Migration and rollback

The mesh is additive: `startPeerMesh` is a new module, and `CinemaView` switches
to it in one commit. Reverting that commit restores the two-person session
without touching Rust, SQLite or the wire format. Rust per-pair addressing is
backward-compatible because the target field is optional in a two-person room.

## Riskiest assumption

That one host can encode and forward N-1 camera streams while serving movie
chunks without collapsing. Proven by per-peer `encodeUtilization` and
`outboundKbps` sampling, and bounded by keeping video gated behind the measured
capacity advice. **Not yet proven on real hardware**: no multi-device call was
possible on this machine (see `docs/M13_REPORT.md`).

## Delivery plan (phased, reversible)

1. Rust: per-pair addressing and `MP-CALL-016` (done, `fce9cbb`).
2. Session manager + fake-network integration tests (done, `a0edcee`).
3. Cinema wiring, group overlay, capacity gate (done, `2dc7fa9`).
4. Physical multi-device call and bandwidth/CPU measurement — open, needs
   authorized devices; `docs/M13_REPORT.md` records it as unmeasured.
5. Retire `startRealCallSession` once its tests move to the mesh — open.

## Success criteria

1. Every seated member has its own connection and remote stream (asserted by
   `opens one connection per member and captures the camera once`).
2. A signal is applied only to its sender's connection (asserted by
   `routes each member's answer to its own connection and no other`).
3. Mute/camera/privacy reach every connection without renegotiation (asserted).
4. Removing or losing one member leaves the others connected (asserted).
5. Two-person call behaviour unchanged (asserted by
   `keeps the two-person call working: host offers, guest answers`).
6. Real three-device call with measured bandwidth/CPU — **not verified**.
