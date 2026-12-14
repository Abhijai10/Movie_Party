# M25A — Advanced playback transactions and group reliability

Date: 2026-12-14. Branch: `integration/m0a-baseline`. Batch base: `3bb4705`
(M24A closeout). Every claim below comes from a command run in this batch;
where nothing was run, it says so.

## 1. Baseline

`cargo test --lib` on the clean tree at `3bb4705` (before any edit) finished
**1355 passed; 3 failed; 15 ignored**, exit 101. The two named failures,
`media::stream::range_server::tests::stalled_clients_cannot_exhaust_the_connection_pool`
and `media::transfer::tests::defers_the_edge_check_until_the_edge_is_contiguous`,
both pass when run in isolation (`--test-threads=1`, 2 passed / 0 failed), the
same parallel-paced-test interference documented in `docs/M24B_REPORT.md`.
They are not product defects and are left alone.

## 2. Distributed rendition switching

### What the transaction already did

`playback/rendition.rs` (coordinator), `app_runtime/rendition_switch.rs`
(runtime driver), `playback/advanced.rs` + `playback/commands.rs` (authoring)
and `network/quic.rs` (transport) form one two-phase transaction: prepare
announced to every seated guest, validation by manifest media id, abort on any
refusal/timeout/host failure, commit after every verdict. The audit traced
these behaviours to code and to existing tests:

| Listed case | Behaviour found | Pinned by |
|---|---|---|
| Guest never answers prepare | prepare times out, room stays on original, explicit refusal | `playback::rendition::tests::a_guest_that_never_answers_times_the_switch_out` |
| Guest disconnects after preparing | seat stops being waited for; no commit without its verdict | `app_runtime::rendition_switch` roster tests |
| Guest misses an abort | late abort for a superseded switch is ignored; guest offer replaced only by a newer prepare | `rendition::tests::a_late_abort_cannot_clear_a_newer_prepared_rendition` |
| Host fails to open the encoded rendition | withdraw offer, restore original player state, delete the partial file, explicit `MP-QUALITY-005` | `apply_rendition` failure path |
| Guest fails to open the committed rendition | stays on original with explicit `MP-RENDITION-003`, never ack-clean | `guest_commit_rendition` error branch |
| Stale switch ids from a previous room | guest refuses a switch whose room generation differs (`MP-RENDITION-001`) | `rendition::tests` stale-generation case |
| Seek/pause during preparation | host player untouched during prepare; commit restores the announcement playhead for everyone (the authoritative position), so the room converges | `an_aborted_switch_leaves_the_host_player_untouched`, `commit_restores_…` |
| Disk quota / partial write | pre-flight `MP-ENCODE-203`, output validated (height/duration/seekability) before commit, partial removed on every failure path | `media::encode::tests` quota/output cases |
| Room teardown while the encoder runs | `cancel_playback_transcode` token is supervised by `EncodeRun`; teardown aborts the job and removes the partial | `media/encode.rs` cancel test |
| Encoder output checks | real dimensions, audio, timeline duration and seekability probed before the switch; content-hash media id; output path guarded by `is_safe_media_id` and never the source | `media::encode::tests` |

### Defects found and fixed

1. **A commit was a broadcast hope (protocol gap).** Nothing told the host a
   commit had landed, and a guest that missed the event kept playing the
   original while the room moved — with no in-band recovery (`SyncSnapshot`
   carries no media id). Fixed: guests send `RenditionCommitAck` after they
   apply a commit; the host records which seats are still unproven, re-sends
   the commit up to four times 1.5 s apart, clears the record on room
   teardown, and a duplicate commit only restores the playhead. A reconnect
   already refetches the host's served file, so reconnect recovery existed;
   the connected-seat hole is what this closes.

2. **A superseded switch could clear the newer job and race its commit.**
   `begin_transcode` overwrote the panel's job row, orphaning the older
   encode's cancel token; the older flow then erased the newer row and could
   apply its rendition after a newer request existed. Fixed: the job is
   token-owned (`finish_transcode_owned`/`take_transcode_owned`), a superseded
   encode is cancelled and its output deleted, and a switch that is no longer
   current returns `MP-ENCODE-205` instead of committing.

3. **A failed encode left a zombie job.** Every error after `begin_transcode`
   now takes the job out on the error path, so the panel never shows an encode
   nobody can cancel.

4. **Consent revoked mid-encode was ignored.** `revoke_share` now cancels the
   running encode, and the switch rechecks consent after the encode and
   discards the rendition (`MP-QUALITY-001`) rather than committing a film the
   host no longer shares.

The 1× encode threshold, the 10 s certification floor and the smoke/certification
split from M24A are untouched.

## 3. Adaptive measurements

Quality samples are produced by `AppRuntime::sample_quality` from
`quality_reading()`: delivered bitrate and dropped frames from the local
player, available goodput from the real chunk-transfer loop, decode CPU from
the process. The adaptive policy (`media/quality.rs`) consumes only those
samples and enforces a minimum sample gap. No policy microbenchmark feeds it.
Default enablement is not driven by any synthetic number: the panel reports a
tier as active only after `apply_rendition` switched a validated rendition in.

## 4. Group calls and capacity

`src/call/peerMesh.ts` was audited against the brief's list and already covers
it: one `RTCPeerConnection` per authorized member, a serial per-pair signal
queue with generation fencing, stale ICE/SDP dropped by host timestamp,
simultaneous offers resolved by device id, failed pairs isolated, member
removal closing only that pair, reconnect restarting only that pair, one shared
capture acquired once and released once, and privacy toggles applied to the
shared track (so every sender). 74 call/group tests pass.

**MP-107 (callSession retirement):** production imports only three tier
helpers (`senderParametersForTier`, `trackConstraintsForTier`,
`CameraTierState`) from `src/call/callSession.ts`; the call harness itself is
exercised only by its own test file. Retirement would delete the only coverage
of that harness, so it is not retired here; the migration is complete and the
residual file is a follow-up candidate with its test.

**Capacity measurement age:** `PartyCapacitySnapshot` labelled an uplink
"measured" without saying when, so a figure from an old transfer read as
current capacity. It now carries `measured_age_ms` (None for configured and
defaulted uplinks — a decision or a bound is not an observation) and the panel
says "moments ago" / "N min ago". Seat ceiling is reported from `MAX_GUESTS`.

## 5. Verification

Checks run on the final code of this batch:

- `cargo test --lib`, two full runs: each **1363 passed; 3 failed; 15
  ignored**, exit 101. The two runs name different failures (run 2:
  `a_request_for_the_whole_file_is_bounded_not_buffered`,
  `loopback_local_perfect_moves_real_file_bytes_end_to_end`,
  `ownership_records_keep_failure_reason_and_allow_retry`), and that trio
  passes in isolation (`--test-threads=1`, 3 passed / 0 failed). The baseline
  behaved the same (1355 passed, 3 failed, different names, passing isolated).
  This is the parallel-paced-test interference documented in
  `docs/M24B_REPORT.md`; none of the flaky tests live in a module this batch
  changed, and the pass count moved exactly by this batch's 8 new tests
  (1355 → 1363).
- Targeted: `cargo test --lib -- rendition_switch` (8 passed),
  `-- playback::commands` (23 passed), `-- playback::rendition` +
  `network::quic::tests` (96 passed across the rendition suites),
  `-- uplink` (10 passed).
- `npx tsc --noEmit`: clean. `npx eslint` on every changed frontend file: clean.
- `npx vitest run`: **748 passed** across 62 files, including the new capacity
  age assertions and the 74 call/group tests.

## 6. Not verified (owner-operated)

- Physical four-to-six-person group call over real networks: the loopback and
  component tests prove per-peer isolation and capacity arithmetic, not
  physical support. No second Mac/phone was available. Owner steps: host with
  four guests on separate machines, verify each sees and hears every other,
  one guest leaves and rejoins, and one guest's network drops while the others
  keep their calls.
- Adaptive quality under real network variation (a measured goodput change
  driving a real tier switch across two machines).
- The commit-ack retransmit observed between two packaged apps losing one
  QUIC packet in the wild.
- R-205/R-206 from M24B remain exactly as recorded there; this batch did not
  re-run them.
