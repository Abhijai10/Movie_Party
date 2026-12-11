# ADR-0008 — Small Private Group Parties (M13)

Status: Accepted (M13)
Date: 2026-12-11
Related: ADR-0001 (wire format), ADR-0006 (unified playback), ADR-0007 (call networking and ducking), PROTOCOL_SPEC §10, MASTER_PRD §Local Perfect

## Context

Movie Party V1 was built, tested and shipped as a **two-person** app. That is not
an accident of configuration: the two-peer assumption is asserted in the transport,
in the runtime state and in the readiness consensus. M13 asks for small private
group parties without hosted infrastructure, without breaking the two-person
experience, and without advertising a limit the build cannot honour.

### What the current system actually does (read from source, M13 assessment)

1. **Transport admits exactly one authenticated peer.**
   `MAX_AUTHENTICATED_PEERS = 1` (`src-tauri/src/network/quic.rs:58`) and
   `AuthenticatedPeers` stores the slot as a single `Option<(device_id, generation)>`
   (`quic.rs:959-962`). The mismatch is not trusted to documentation: a `const`
   assert refuses to compile if the number is raised without changing the
   representation (`quic.rs:76-79`). A second *different* peer is refused with
   `SERVER_FULL` at the authorization boundary. `MAX_CONCURRENT_CONNECTIONS = 8`
   (`quic.rs:71`) bounds *unauthenticated* connections, not members.
2. **Runtime state is two slots.** `local_participant` plus
   `peer_participant: Option<ParticipantSnapshot>` (`app_runtime.rs:629-630`);
   the snapshot vector is built as "me plus at most one peer"
   (`app_runtime.rs:9402-9407`), and roles are uppercased to `HOST`/`GUEST` for
   the TypeScript gate (`app_runtime.rs:9408-9414`).
3. **Readiness consensus is 2-ary by signature.** `V1_PARTICIPANT_COUNT = 2`
   and `all_participants_ready(host, guest, minimum_buffer_ms)`
   (`src-tauri/src/sync/consensus.rs:1,28-38`).
4. **Buffer blame has one slot.** `room.buffering_participant: Option<String>`
   (`app_runtime.rs:268`).
5. **Event fan-out is already group-shaped.** The host gives every connection its
   own forwarder task subscribed to one `tokio::sync::broadcast` channel
   (`quic.rs:1815-1858`), and envelopes carry `sender_device_id`
   (`quic.rs:90-104`). Lag is non-terminal by design (`classify_event_poll`,
   `quic.rs:1930-1950`). Delivering to N peers therefore needs **no design
   change** — only admission and runtime state are two-person.
6. **Media is served by the host, per guest.** `fetch_local_media_chunk` reads
   chunks out of the host's own file on request (`quic.rs:1472, 2596-2630`);
   the host-side chunk cache (`media/cache/mod.rs`) is shared read-only. Host
   **uplink = guests × stream bitrate**; disk and cache work is amortised, the
   network cost is not.
7. **Calls are pairwise WebRTC with host-relayed signalling.** `CallSignal` is
   rebroadcast through the host (`quic.rs:2540-2552`) while audio flows over a
   direct `RTCPeerConnection` pair (`src/call/webrtc.ts:90-221`). Signalling
   scales as a star; media does not exist yet beyond one pair.
8. **Tailscale is the network substrate** (ADR-0004, `tailscale_bind_addr`,
   `quic.rs:1587`); there is no relay, server or account in the data path.

### Requirements and constraints

| Concern | Requirement |
| --- | --- |
| Topology | Tailscale underlay, no mandatory hosted service, no new paid dependency |
| Group size | Small and *private*: friends in one household-scale party, not a broadcast |
| Host bandwidth | Must be bounded by measurement of the host's own uplink, not by hope |
| Two-person mode | Stays a first-class mode: identical behaviour and copy for 1 host + 1 guest |
| Authority | One authority per room — never two competing coordinators (ADR-0006) |
| Honesty | Never advertise a participant limit the build has not been tested for |
| Failure | A dropped guest must not stall a group; a host leaving must be explicit |

Assumption (stated, not inferred): parties run on a tailnet of trusted devices
that can reach the host. Guest-to-guest reachability is *not* assumed — see
decision 4.

## Options considered

### A. Keep the star and widen it — host relays control, host serves media, audio in a mesh

The host owns authority (as today), fans events out over the existing broadcast
channel, serves media chunks per guest, and relays WebRTC SDP/ICE so each pair
connects directly.

- Control plane: O(N) per event, already implemented.
- Media: host uplink = N × bitrate — the binding constraint.
- Audio: each member sends (N-1) × ~32 kbps.
- Needs: peer registry, roster state, N-ary readiness, per-pair signalling.
- **No guest-to-guest reachability required** for control or media; only for audio.

### B. Mesh everything — guests also relay media chunks to each other

Chunks are pulled peer-to-peer; host upload drops to ~one stream.

- Best-case bandwidth, but every guest needs every other guest reachable *and*
  the chunk cache replicated per guest (disk cost N × file size).
- Deterministic integrity of the shared timeline is hurt: a guest can receive
  different chunks from different peers, so "the same movie" is no longer
  byte-identical per viewer without extra hashing.
- A guest's uplink becomes the room's problem; the weakest laptop throttles the
  group.
- Significantly more code and more failure modes (swarm membership, eviction).

### C. Hosted SFU / relay (LiveKit, mediasoup, a VPS)

- Scales furthest and is the only option that scales past ~6 with video.
- Violates the constraint: mandatory hosted infrastructure and (usually) cost;
  also breaks the "no account, tailnet only" privacy story of V1.

### D. A + a measured cap (chosen)

Option A with an explicit, measured ceiling: transport hard cap of **6
participants** (1 host + 5 guests); the *advertised* capacity is derived from the
host's configured uplink and the current stream bitrate, never above the hard cap;
media fan-out is refilled per guest from one shared cache read; audio is pairwise
with the host relaying SDP only.

## Decision

1. **Topology stays a star for authority and media, a mesh only for audio.**
   One authority per room (the host), matching ADR-0006's single coordinator.
   Guests talk to the host; the host fans out.
2. **Bounded group size.** Hard transport ceiling: `MAX_AUTHENTICATED_PEERS = 5`
   guests (6 participants). The *effective* capacity is
   `min(hard cap, floor(uplink_budget / stream_bitrate))`, computed in Rust from
   the host's configured budget. The two-person default is 1 guest — the
   behaviour, copy and tests of V1 are unchanged when a party has two members.
3. **Admission is authorized, not open.** A guest still authenticates with the
   room credentials and device key; on top of that the host enforces: capacity,
   a per-room invite list, and an explicit *not invited / refused* code. A host
   can remove a member; that member's connection is closed with a stable code and
   re-authentication is refused for the room.
4. **Audio is pairwise with host-relayed signalling; guests need not see each
   other.** Each pair exchanges SDP/ICE through the host's `CallSignal` relay,
   addressed per pair. A pair that cannot connect degrades to "host audio only"
   for that guest instead of failing the call.
5. **Readiness is N-ary with a bounded wait.** *All* seated participants must be
   ready to start; a participant that does not report within the readiness
   window is dropped from the *start* decision (and reported in the UI), so one
   dead laptop cannot hold a group forever. Playback commits stay host-authoritative.
6. **Reconnect is per member and does not stop the group.** A disconnecting
   guest is marked `disconnected` in the roster; buffering blame is a *set*, not
   a single slot, so one buffering guest pauses the group only while its stall
   exceeds the group window.
7. **Host termination is controlled.** The host can end the party for everyone
   (existing behaviour, now with an explicit group notice) or hand authority to a
   guest (`Handover`). Handover transfers the room authority and roster; it does
   **not** transfer a local media file — if the movie is a local file served by
   the outgoing host, the party continues but the new host must load the same
   file (matched by manifest identity) or the party degrades to chat/provider
   playback. This limit is documented and surfaced in the UI rather than hidden.
8. **Nothing about the limit is advertised as a capability.** UI copy states the
   party size the current connection supports and says it depends on the
   connection; the `M13_REPORT` records exactly which sizes were measured and on
   what hardware. A size is called "verified" only when it was run.

## Consequences

- `AuthenticatedPeers` becomes a bounded map keyed by device id; the `const`
  assert is replaced by an invariant assert (`capacity >= 1`) and capacity comes
  from the server config. `MAX_CONCURRENT_CONNECTIONS` rises accordingly
  (capacity + headroom for pre-auth probes).
- `peer_participant: Option<_>` becomes an ordered roster (`BTreeMap` by device
  id, host first) with roles; every existing single-peer code path that reads it
  must be visited — this is the largest mechanical risk, and it is why the
  two-person mode is pinned by tests that run *before* the generalisation.
- `all_participants_ready` keeps its 2-ary form for V1 compatibility and gains
  an N-ary sibling; readiness state is per member.
- Host uplink is the constraint that matters; the report measures control,
  readiness and audio costs directly, and states plainly that multi-device media
  fan-out on real consumer uplinks was not measured here (no second device in
  this run).
- Rejected: mesh media (B, correctness and weakest-link cost) and hosted relay
  (C, mandatory infrastructure).

## Amended (M13 delivery, 2026-12-11): host handover deferred

Decision 7 promised host handover. Delivery found that the pieces handover
needs are the ones that do not exist yet in this codebase: the host's media
chunk serving is bound to the outgoing host's process (the chunk stream is
served from its own file handle, `fetch_local_media_chunk`), and the sync
coordinator's clock calibration state is host-local. A handover that moved only
the roster would leave the new host unable to serve the film and the group's
timeline unanchored — worse than no handover, because it fails *after* the
host has already left.

Handover is therefore **deferred, not silently dropped**: M13 delivers
controlled host termination (the `RoomClosed` event every guest receives with
the host's name) and host member removal, and the UI says plainly that ending
the party ends it for everyone. A future milestone can add handover by first
making media serving transferable (chunk serving from a re-openable manifest)
and the coordinator's clock state migratable; that work is a prerequisite and
is recorded here so it is not rediscovered.

## Failure modes

| Failure | Behaviour |
| --- | --- |
| Guest drops mid-film | Roster marks disconnected; group keeps playing; host UI shows who left |
| Guest stalls buffering | Pauses group only past the group window; blame shown per member |
| Host's uplink saturates | Effective capacity shrinks; new joins get `SERVER_FULL` before degrade |
| Host quits | Party ends for all with an explicit notice unless handover was performed |
| Pair audio fails | That guest falls back to host-only audio; no call teardown |
| Stale peer connection | Generation-stamped guards keep a replaced connection from evicting its replacement |

## Migration and rollback

Migration is incremental and reversible: transport registry → roster state →
N-ary readiness → removal/handover → audio mesh → UI. Each step is a commit that
builds and keeps the two-person tests green; rollback is reverting the step,
because none of them rewrite persisted SQLite state or the wire protocol's
existing message shapes (new fields are additive and optional, as in ADR-0001).

## Riskiest assumption

That "the two-person code paths are all reachable from `peer_participant`". If a
subsystem secretly keys on *the* peer (`state.peer_participant.as_ref()` as a
proxy for "the other side"), group sessions will silently mis-behave — e.g. a
provider-control event lands on the wrong member. Proven first by an inventory of
every read of `peer_participant` and by roster tests before any UI work.

## Success criteria (measurable)

1. Transport admits exactly the configured capacity and refuses the next peer
   with `SERVER_FULL`, proven by loopback tests at 2, 3 and 6 clients.
2. Six loopback guests receive every host event (chat/playback) with no drops
   under a burst; lagged forwarders recover rather than terminate.
3. Readiness starts only when all *live* members are ready; one stalled member is
   named and the start decision is documented per policy.
4. A removed member cannot re-authenticate; a disconnected member does not stop
   the group.
5. Host handover moves authority and the roster, with the local-file limit in UI.
6. CPU/memory/bandwidth of the host measured with 1, 3 and 6 members on loopback,
   recorded in the report; the advertised capacity in the UI never exceeds the
   measured/configured bound.
