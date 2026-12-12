# M13 — Group parties: report and measurement checklist

Branch `integration/m0a-baseline`. This report covers the M13 scope as it stands
after M19B (participant runtime and UX) and M19C (group call). The architecture
decision is ADR-0008; the call topology is ADR-0009.

Relevant commits:

| Batch | Commit |
| --- | --- |
| M19B runtime, capacity, roster | `74f6e7d`, `639b974` |
| M19C per-pair signalling (Rust) | `fce9cbb` |
| M19C peer mesh + integration tests | `a0edcee` |
| M19C Cinema wiring, capacity gate, group overlay | `2dc7fa9` |

## What the group part is

A star, per ADR-0008: one host owns authority and serves the film; 1–5 guests
join over the existing QUIC/Tailscale transport. The build ceiling is
`MAX_GUESTS = 5` (`src-tauri/src/network/quic.rs:60`), the default seats are 2
participants, and the advertised capacity is
`min(seat ceiling, floor(host uplink / per-guest stream cost))`
(`src-tauri/src/room/capacity.rs`).

Call audio/video follows ADR-0009: host-relayed, per-pair addressed signalling,
one `RTCPeerConnection` per pair (`src/call/peerMesh.ts`). The host holds one
connection per guest; a guest holds one to the host. Capture is acquired once
and its tracks are shared by every connection.

## Group sizes actually verified

A size is listed as verified only for the layer that was run.

| Size | Layer | Evidence | Status |
| --- | --- | --- | --- |
| 2 (host + guest) | Product path, signalling and lifecycle | `peerMesh.test.ts` "keeps the two-person call working: host offers, guest answers"; Rust teardown/onboarding tests | Verified (synthetic WebRTC network) |
| 3 (host + 2 guests) | Per-pair routing, readiness, removal | `peerMesh.test.ts` "routes each member's answer to its own connection and no other", "closes only the removed member's connection"; Rust `group_countdown_waits_for_every_member_and_names_the_blocker` | Verified (synthetic WebRTC network, no real media) |
| 4–6 | Seating and capacity arithmetic only | `quic.rs` registry test refuses a fourth guest in a three-seat room; `capacity.rs` "a strong uplink carries a full ceiling group" | Model verified; **no call was run** |
| 3+ real devices | Media, bandwidth, CPU | — | **Not verified** (no authorized devices on this machine) |

## Outstanding measurement checklist

The checklist ADR-0008 deferred. Nothing here is filled in from a model; a row is
"measured" only when a real run produced the number.

| # | Measurement | Method | Status |
| --- | --- | --- | --- |
| 1 | Host uplink used by the film per guest | `PartyCapacityPanel` per-guest bitrate during a real stream | Unmeasured (no real group stream) |
| 2 | Host uplink used by the call per guest, video on | `PeerCallView.stats.outboundKbps` summed over peers, 60 s window | Unmeasured (instrumented, no device run) |
| 3 | Host encoder cost per extra guest | `stats.encodeUtilization` per pair | Unmeasured (instrumented, no device run) |
| 4 | Guest uplink for its own camera + voice | Guest-side `outboundKbps` | Unmeasured |
| 5 | Voice-only party uplink | Advice `VOICE_ONLY` + measured `outboundKbps` | Unmeasured |
| 6 | Reconnect time after a guest drops | Timestamp of `PeerDisconnected` → `PeerAuthenticated`, ready re-vote | Unmeasured |
| 7 | One pair failing does not disturb the rest | `peerMesh.test.ts` "reports one failed pair without taking the other down" | Verified at signalling level |
| 8 | Real 3-device call, then 4, 5, 6 | Authorized devices on one tailnet | **Blocked**: no devices available |

How to take rows 1–6 once devices exist:

1. Start a party with the host and at least two guests on the same tailnet, host
   on a wired or known uplink, film served from a local file.
2. Open the Cinema; the group strip shows one tile per peer. Read
   `outboundKbps` / `encodeUtilization` from the tile after 60 s of playback with
   the camera on, then repeat with the camera off.
3. Record the numbers in this table with the date, host machine and guest count.
4. Only raise an advertised size in the UI copy after the row for that size is
   filled in.

## Checks run

At `fce9cbb` (Rust; unchanged since):

- `cargo test --lib --offline -- --test-threads=1` — 1289 passed, 0 failed,
  15 ignored.
- `cargo clippy --lib --tests --offline -- -D warnings` — clean.

At `2dc7fa9` (frontend):

- `npx vitest run` — 701 passed / 60 files (includes 15 peer-mesh tests and 8
  Cinema wiring contract tests).
- `npx tsc --noEmit` — clean.
- `npx eslint` on every changed frontend file, `--max-warnings 0` — clean.
- `npm run build` — passed (existing chunk-size warning only).

## Blocked / not verified

- Visual render of the group strip and roster at 390 px and 1280 px —
  **BLOCKED** on this machine (no browser launch, no Keychain, per project
  rule). UI evidence is the source-contract tests, not a screenshot.
- Every row of the measurement checklist that needs a second or third physical
  device — no authorized devices here.
- A real multi-device call over Tailscale — not attempted.
- `src/call/callSession.ts` remains the single-pair implementation used by its
  own tests; the product path is the mesh. Retiring it is open work.
