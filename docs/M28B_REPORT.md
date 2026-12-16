# M28B — Mobile Request Safety and Schedule Persistence

Date: 2026-12-17 (IST). Branch `main` (per M27A; no new branches). Batch base:
`8322f57` (M27B follow-up). M24B's schedule editing, deletion tombstones,
preload fix and mobile request-ID support are preserved and extended.

## 1. Atomic request deduplication

Reproduced: `dispatch_mobile_command` checked `applied_commands.contains_key`
before the authorization recheck, then inserted the id only after the recheck
and commit-gate block. Two simultaneous requests carrying the same device id
and request id both passed the check and both executed the effect. M24B's
single-in-flight assumption held only for the shipped page, not at the server
boundary.

Implemented in `src-tauri/src/app_runtime/mobile.rs`:

- `MobileState.applied_commands` now holds `CommandRecord { payload,
  generation, at, in_flight }`, keyed `device_id:request_id`.
- `reserve_mobile_command` reserves the id atomically under the runtime lock
  before any effect can run. A fresh command gets `in_flight = true`; a
  simultaneous duplicate waits on a `Condvar` (bounded to 10 s total) and then
  re-evaluates the table, so the effect runs at most once.
- The reservation stores the canonical command payload
  (`canonical_command_payload`: action plus normalized fields, excluding the
  request id) and, for room-scoped actions, the captured session generation.
  Reusing the id with a different canonical payload returns 400 `MP-MOB-010`;
  reusing it for a replacement room generation returns 409 `MP-MOB-009`.
- `finish_mobile_command` marks a success completed (kept for the retry
  window) and removes a failed reservation so a later retry can be validated
  and attempted again.
- Bound and expiry: completed ids expire after `COMMAND_DEDUP_TTL` (300 s);
  the table is capped at `APPLIED_COMMANDS_CAP` (256) by evicting the oldest
  completed record; at most `MAX_IN_FLIGHT_COMMANDS` (64) run at once, past
  which new commands get 429 `MP-MOB-011`. In-flight records are never pruned.
- Restart behaviour: the table is in-memory only. After a desktop restart the
  ids are gone, so a retry that outlives a restart may apply again; this is not
  claimed as globally persistent exactly-once. Durable schedule rows (tombstones
  and status guards) and watchlist rows still constrain replay/recovery.
- Lost responses, polling, reload, concurrent tabs and retries: the page already
  sends a `requestId` and retries once; duplicates now wait or read the
  completed record and receive the current room state, never a replayed effect.

## 2. Authorization and cached responses

- Authentication (`authenticate_mobile`) still runs before any dedup lookup.
- Before a completed duplicate is answered, and again immediately before any
  protected room state is returned (GET `/api/state`, pairing response,
  command response), `recheck_mobile_command` re-reads the paired-device row,
  enforces idle-token expiry (bumping the grant epoch and deleting the row when
  expired), and re-checks the action capability against current grants.
- A revoked device, an expired token or a device whose grant was narrowed can
  no longer read an earlier cached success. Tests:
  `a_narrowed_or_revoked_device_cannot_read_a_cached_success`,
  `reusing_a_request_id_with_a_different_payload_is_refused_over_http`,
  `reusing_a_request_id_in_a_replacement_room_is_refused`,
  `simultaneous_requests_with_one_request_id_execute_once`,
  `completed_request_ids_expire_and_stay_bounded`.
- Existing room-generation commit checks, revocation completion boundary and
  shutdown-listener path are unchanged; `mobile_stop` still stops accepting and
  drops the listener.

## 3. Read-side privacy

Capability mapping (documented on `mobile_room`):

- Read: `ViewRoom` gates the entire room projection.
- Mutation: `PlayPause`/`Seek` for playback, `SendChat` for chat, `React` for
  reactions, `Watchlist` for watchlist ticks, `Schedule` for schedule
  cancel/respond; host-only checks remain in the runtime.

Least-privilege filtering in `mobile_room`:

- Schedules are limited to live upcoming statuses (`Planned`, `WaitingForPeer`,
  `Accepted`, `Transferring`); `Deleted` tombstones, `Cancelled`, `Completed`
  and `Failed` rows are excluded.
- Watchlist entries are existing unwatched, non-deleted, top-20 rows; pending
  schedule remains guest-only; no tokens, file paths, peer addresses or
  provider URLs are projected.
- Error diagnostics (`player.error` and top-level `error`) pass through
  `phone_safe_diagnostic`, which replaces messages containing URLs, `file:`,
  `magnet:`, local filesystem paths (`/Users/`, `/Volumes/`, `/private/`) or
  credential-looking query keys with a generic note, and truncates others to
  240 characters.
- Watchlist/schedule read failures are returned as 409 `MP-MOB-009` instead of
  silently becoming empty collections.

Test: `the_phone_projection_hides_deleted_tombstones_and_private_diagnostics`
(plus existing projection tests).

## 4. Schedule lifecycle

- `MoviePartyDb::edit_schedule` performs media, preload and start edits in one
  conditional `UPDATE` bounded to live statuses; `edit_schedule` returns the
  row count. `update_and_broadcast_schedule_media` validates media id and
  preload ≤ start, refuses when 0 rows changed (`MP-SCHEDULE-004`) and only
  then broadcasts. A delete racing an edit cannot be overwritten or reported as
  a successful edit.
- Scheduler worker: after `claim_due_schedule` it re-reads `schedule_status`
  and requires `Claimed` before invoking the preload executor; after the
  executor returns `Started` and `update_schedule_status(..., "Transferring")`
  it re-reads and requires `Transferring` before incrementing the preload
  count, notifying or broadcasting. A schedule deleted or cancelled before or
  while starting cannot be announced or counted as an active transfer.
- Existing durability: `Deleted` tombstones survive restart, repeated create,
  stale status updates and phone projections; due/preload scans and claims
  exclude tombstones and cancellations.
- Tests added to existing files:
  `edit_schedule_never_reports_success_on_a_tombstone`,
  `deleted_and_cancelled_schedules_cannot_be_claimed_for_preload`,
  `schedule_deleted_while_preload_starts_is_not_announced_as_transferring`
  (`src-tauri/tests/m4_closure.rs`), plus existing schedule/restart suites.
- Deterministic UTC scheduling (`scheduling::calculate_preload_start`) and local
  presentation are unchanged.

## 5. Storage and watchlists

- `MoviePartyDb::schedule_status` reports the durable status including
  tombstones.
- Watchlist upsert now refuses a stale live copy (`deleted == false`) over an
  existing newer-or-equal tombstone (`updated_at_ms <= tombstone.updated_at_ms`)
  so a peer's offline copy cannot resurrect a deletion; a genuinely newer
  restore still wins by LWW.
- Failed durable commits propagate as errors rather than being acknowledged:
  tests use SQLite `RAISE(ABORT)` triggers on schedule and watchlist updates to
  prove `edit_schedule` and `upsert_watchlist_entry` return `Err` and leave the
  durable row unchanged.
- Mobile display errors from unreadable schedule/watchlist storage are surfaced
  as errors (see §3), not empty collections.

## 6. Verification

Commands run in this batch (Rust env:
`CARGO_HOME=/Volumes/T7 Shield/PROJECTS/Movie_Party/target/tmp/m27a-cargo-home`,
T7 `TMPDIR`, `cargo test --offline`):

- `cargo fmt --manifest-path src-tauri/Cargo.toml` — applied to the four changed
  Rust files.
- `cargo test --lib --offline app_runtime::mobile::tests` — **41 passed;
  0 failed**.
- `cargo test --lib --offline storage::sqlite::tests` — **68 passed; 0 failed**.
- `cargo test --lib --offline schedule` — **23 passed; 0 failed**.
- `cargo test --test m4_closure --offline schedule` — **11 passed; 0 failed**.
- `npx vitest run` — **62 files, 769 tests passed**.
- `npx tsc --noEmit` — exit 0.
- Broad `cargo test --test ... --tests` run also executed the full lib suite:
  two unrelated tests failed under that loaded run —
  `providers::chrome::tests::launch_child_exit_is_reaped_not_leaked` and
  `media::local_perfect::tests::loopback_local_perfect_survives_reconnect_and_completes_transfer`.
  Both touch code outside this batch; each passed when rerun individually
  (`1 passed` each). They are recorded as load-sensitive flakes, not fixes.

## 7. Open / limits

- Real iOS/Android app runs and physical two-device schedule synchronization
  rows remain pending until owner-operated tests occur. No packaged app or
  browser was launched (project keychain/browser rule); no physical test is
  claimed.
- Request dedup is per desktop process and in-memory (300 s window, 256 cap);
  it does not persist across a desktop restart and is not a distributed lock.
- HTTP tests use the real isolated loopback listener and in-memory SQLite
  databases; schedule/restart tests use temporary SQLite files on the T7.
