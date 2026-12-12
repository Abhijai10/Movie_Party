# M19B — Group party runtime and participant UX

Branch `integration/m0a-baseline`. Runtime/capacity commit `74f6e7d`, UI commit
`639b974`. ADR-0008 and the M13 foundation (roster module, capacity calculator,
`remove_party_member`, `set_party_uplink_bps`) were already in place; M19B makes
the runtime N-ary-safe, measures the host uplink honestly and puts the real
roster on screen.

## What changed

### Readiness, membership and teardown — `src-tauri/src/app_runtime.rs`

- `group_readiness_blockers` projects the seated roster onto the coordinator's
  guest vote and returns the blocking members by display name. Both start paths
  (`host_play`, `request_play_countdown`) gate on it, so a three-plus room never
  starts on one guest's vote. A successful start clears `state.error`, which
  previously kept a stale `MP-SYNC-004` on screen (MP-100).
- `refresh_group_consensus` recomputes the coordinator vote after every
  `GuestReadyState`, `PeerAuthenticated`, `PeerDisconnected` and removal, and
  emits a snapshot. Readiness updates used to mutate the roster without
  emission, so the UI showed the previous votes (MP-101).
- `forget_member` backs `remove_party_member` and every transport-level
  departure: the device leaves the roster and its ready vote/buffer leave the
  coordinator, so a removed member cannot hold the room in ReadyCheck (MP-102).
- A reconnecting device keeps its identity and seat, is marked connected and
  not ready, and must vote again; a disconnect stops blocking the remaining
  members without ending their party.
- `UplinkSample` stores the **minimum** rate observed from seated guests only;
  an unseated device's sample cannot inflate the advertised capacity.

### Capacity — `src-tauri/src/network/quic.rs`, `src-tauri/src/room/capacity.rs`

- `uplink_sample_bps` converts real bytes/elapsed into bits per second and
  refuses anything under 256 KiB or 1 ms, so a buffered `write_all` cannot
  produce a fabricated figure. The host samples `udp_tx.bytes` across the write
  and `finish` of a served media chunk and emits `QuicHostEvent::UplinkSample`.
- `PartyCapacitySnapshot` carries `source` (`measured`, `hostConfigured`,
  `conservativeDefault`) and `seatCeiling` (`quic::MAX_GUESTS`) with `measured`
  true only for a real sample. An explicit host setting wins over a measured
  value; an unmeasured, unconfigured host gets the conservative two-person
  capacity. The panel names the limiting factor instead of hardcoding it.

### Participant UI — `src/components/mp/`, `src/views/`

- `ParticipantRoster` renders one row per device id (not host + first guest):
  name with `· You`, HOST/GUEST role, Ready/Buffering/Getting ready/Offline,
  the buffering list from `snapshot.buffer.bufferingParticipants`, and whether
  the member can drive playback. The host gets a two-step Remove that calls
  `remove_party_member`; a guest never sees it.
- `PartyCapacityPanel` (Lobby, host only) shows guests, per-guest bitrate, the
  provenance line and the limiting factor, and sets the host uplink through
  `set_party_uplink_bps` (1–2000 Mbps, inline error, "Use default").
- `GroupRosterOverlay` (Cinema) collapses to "N watching" and expands to the
  same roster plus the capacity provenance.
- `ReadyCheckView` uses the row variant of the same roster; the fixed
  `ReadyPill` pair is gone. `LobbyView` no longer derives `const guest`.
- `EndPartyConfirmView` now says ending the party ends it for everyone; the
  corresponding assertion in `p2Contracts.test.ts` changed from
  `/both participants/i` to `/everyone in the party/i` because the copy is now
  roster-accurate.

## Evidence

All tests below ran on this tree.

| Area | Test |
| --- | --- |
| Capacity provenance | `an_unconfigured_host_advertises_the_two_person_party`, `a_configured_uplink_raises_the_advertised_capacity`, `a_zero_uplink_is_treated_as_unconfigured`, `a_measured_uplink_from_real_transfer_raises_capacity_honestly`, `the_weakest_observed_transfer_is_the_advertised_uplink`, `an_uplink_sample_from_an_unseated_device_is_ignored` |
| Identity and joins | `concurrent_joins_seat_every_device_with_its_own_identity`, `every_seated_guest_appears_in_the_roster_after_the_host`, `readiness_from_an_unknown_device_invents_no_participant` |
| Readiness | `readiness_is_attributed_to_the_member_that_reported_it`, `group_countdown_waits_for_every_member_and_names_the_blocker`, `a_late_join_must_vote_ready_before_the_group_can_start`, `a_reconnecting_member_keeps_its_identity_and_must_vote_again` |
| Disconnect / teardown | `a_member_that_disconnects_stops_blocking_the_rest`, `one_member_leaving_does_not_end_the_party_for_everyone`, `the_last_member_leaving_takes_the_two_person_disconnect_path`, `a_new_party_does_not_inherit_the_last_measurement` |
| Removal | `removing_one_member_leaves_the_rest_seated_and_ready`, `a_guest_cannot_remove_anyone`, `the_host_cannot_remove_itself`, `removing_a_member_who_is_not_seated_reports_it_honestly` |
| Two-person regression | the three teardown/onboarding tests above plus `p2Contracts.test.ts` "leaves the two-person party exactly as it was" |
| UI roster | `p2Contracts.test.ts` "derives one row per device, not a fixed host/guest pair", "updates the same row as the runtime reports a member's state", "never calls a default or host-typed uplink measured", "names whether the uplink or the seat ceiling is the limit", "wires every group surface and IPC binding to the snapshot roster" |

## Checks

- `cargo test --lib --offline -- --test-threads=1` — **1282 passed, 0 failed,
  15 ignored** (192.32 s).
- `cargo test --lib --offline m13_group_runtime -- --test-threads=1` — 36
  passed, 0 failed.
- `cargo clippy --lib --tests --offline -- -D warnings` — clean.
- `npx vitest run --reporter=dot` — 672 passed / 57 files.
- `npm run build` (`tsc --noEmit && vite build`) — passed.
- `npx eslint` on every changed frontend file — clean.

## Host departure

Handover stays deferred, as ADR-0008 records: the chunk stream and clock
calibration are host-local, so a handover that moved only the roster would fail
after the host left. The host gets controlled termination (`RoomClosed`, with
the host's name for every guest) and a roster-accurate warning that ending the
party ends it for everyone. No local-media handover is advertised anywhere in
the UI or the protocol.

## Blocked / not verified

- Visual render at 390/1280 px — **BLOCKED** by this machine's hard rule (no
  browser launch, no Keychain). The UI evidence is the source-contract tests
  above, not a screenshot.
- A physical room with three or more devices, and a live group stream whose
  real `UplinkSample` changes the advertised capacity — not available here.
- Provider playback and OS-level behaviours are out of M19B scope.
