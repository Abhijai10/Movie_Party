# M24B — Scheduling, mobile and persistence gaps

Date: 2026-12-14. Branch: `integration/m0a-baseline`. Batch base: `26b1011`
(M24A's last commit). Every claim below comes from a command run in this batch;
where nothing was run, it says so.

## 1. What the audit found

### Scheduling (MP-068)

Before this batch, the shipped app could create, list and cancel a scheduled
screening. It could not *edit* one. Confirmed by reading the callers, not the
command list:

| Command | Production caller before | After |
|---|---|---|
| `create_and_broadcast_schedule` | yes (`ScheduleView` form) | unchanged |
| `cancel_and_broadcast_schedule` | yes (Home + form) | unchanged |
| `list_schedules` | yes (Home) | unchanged |
| `update_and_broadcast_schedule` | **none** | `ScheduleView` edit mode |
| `update_schedule_media` | **none** | through the edit path |
| `update_schedule_preload` | **none** | through the edit path |
| `delete_schedule` | **none** | Home row + form |

Three defects sat behind that gap:

1. **Delete hard-deleted the row.** A `ScheduleCreate` replayed from another
   participant's queue after that delete re-inserted it, resurrecting a screening
   the host had removed.
2. **Delete skipped `Transferring`.** The tombstone only covered
   `Planned`/`WaitingForPeer`/`Accepted`/`Claimed`, so deleting a screening whose
   preload had started left it listed.
3. **The host edit guard was "does this id exist".** `list_schedules` still
   returns `Cancelled` rows, so a cancelled id passed the guard, the conditional
   `UPDATE` (bounded to live states) changed nothing, and the command reported
   success for an edit that never happened. The new test failed on this guard
   before the fix.

### Mobile companion

The M16B/M20A/phone-reconnect work already covers room transitions, revocation,
multiple phones and capability narrowing: a command is stamped with the room it
was authorized against and re-checked under the commit gate, revoked devices are
re-checked inside the same critical section, and stale commands are refused. The
gap was **retries**: a phone command carried no id, so a request whose response
was lost either duplicated the effect on a retry or left the person unsure
whether it landed.

### Watchlist and persistence

The watchlist half is already covered and was not changed: the phone's tick goes
through the shared watchlist (`a_watchlist_tick_goes_through_the_shared_watchlist`),
a finished room does not block a watchlist tick
(`a_watchlist_tick_is_not_refused_because_the_room_ended`), and R-181/R-120 hold
in the ledger. What had no test was the **persistence of a schedule deletion
across a restart** — added below.

## 2. What changed

Backend (`src-tauri/src/storage/sqlite.rs`, `src-tauri/src/app_runtime.rs`,
`src-tauri/src/lib.rs`):

- `delete_schedule` writes a `Deleted` tombstone for any non-final status.
- `insert_schedule` refuses to resurrect a final id and stays idempotent for a
  live duplicate (`INSERT OR REPLACE … SELECT … WHERE NOT EXISTS`).
- Media, preload and start updates stay bounded to `Planned`/`WaitingForPeer`/
  `Accepted`.
- The host edit path requires an editable status, and `delete_schedule` now runs
  `delete_and_broadcast_schedule`, so a deletion is announced as well as stored.

Frontend (`src/backend/appRuntime.ts`, `src/components/AppShell.tsx`,
`src/views/HomeView.tsx`, `src/views/ScheduleView.tsx`):

- Upcoming rows gain Edit and Delete next to Cancel.
- Edit opens the schedule screen in edit mode (before this batch it only stored
  the id and stayed on Home), pre-fills movie, date, time and preload, and saves
  through `update_and_broadcast_schedule`.
- A refused delete is reported in both places instead of failing silently.

Mobile (`src-tauri/mobile-web/app.js`, `src-tauri/src/app_runtime/mobile.rs`):

- The page sends a `requestId` with every command and retries a lost response
  once under that same id.
- The desktop remembers applied ids per device (bounded to 256, oldest evicted)
  and answers a repeat from the room it already has without running the effect.
- A refused command is **not** remembered, so a retry still runs and receives the
  same honest refusal.

Test infrastructure:

- The two `runtime_with_db` helpers named their temp directory from a nanosecond
  timestamp alone. Two parallel test threads could land in one directory and
  share one database: one test read another's row (a false pass) and
  `host_cancel_broadcast_marks_cancelled` failed once with a row count of 2 for a
  single insert. Names are now pid + a per-process atomic counter (MP-138).

## 3. Verification run in this batch

| Check | Result |
|---|---|
| `cargo test --lib -- storage::sqlite::tests` | 64 passed, 0 failed |
| `cargo test --lib -- scheduling` (3 consecutive runs) | 20 passed each |
| `cargo test --lib -- app_runtime::mobile` | 34 passed |
| `cargo check --lib` / `cargo check --lib --tests` | exit 0 |
| `npx vitest run` | 748 passed across 62 files |
| `npx tsc --noEmit` / `npx eslint .` | exit 0 |
| `npm run build` | exit 0 |

New tests that pin this batch:

- `host_schedule_update_edits_media_time_and_preload_and_refuses_finished_ids`
- `guest_applies_a_schedule_update_but_a_cancelled_id_is_not_resurrected`
- `a_schedule_deletion_survives_a_restart_and_a_replayed_create`
- `a_retried_command_with_the_same_request_id_is_applied_once`
- `a_refused_command_is_not_remembered_as_applied`
- `MP-068` block in `src/views/p2Contracts.test.ts`
- the lost-response retry test in `src/views/mobileCompanionContracts.test.ts`

## 4. Full lib suite under load — a reading, not a gate

Three full `cargo test --lib` runs on this machine:

| Run | Result | Failures |
|---|---|---|
| HEAD, run 1 | 1355 passed, 2 failed | `reconnect_worker_guard_is_atomic_under_concurrent_calls`, `loopback_local_perfect_moves_real_file_bytes_end_to_end` |
| HEAD, run 2 | 1356 passed, 1 failed | `loopback_local_perfect_moves_real_file_bytes_end_to_end` |
| HEAD, run 3 | 1354 passed, 4 failed | the atomic guard, `range_server_full_get_requires_complete_file`, `create_party_keeps_the_owned_browser_until_leave`, the loopback transfer |

Each of those tests passes when run alone on the same code: the loopback
transfer 6/6 (about 14 s each), the atomic guard 2/2. The failing modules are
network, browser-binary and timing paths this batch does not touch
(`media/local_perfect.rs`, `media/stream/range_server.rs`,
`providers/chrome/mod.rs`); `create_party_keeps_the_owned_browser_until_leave`
also needs a Chrome binary that is deliberately not launched on this Mac.

The pre-batch commit (`26b1011`, in a separate worktree) was measured the same
way for comparison: **1349 passed, 3 failed** — both encode tests and
`bundled_runtime_is_loadable` (the worktree has no staged `libmpv.dylib`, a
gitignored artifact). Different subset, same conclusion: a full-suite run on a
loaded 8-core machine is a reading. The batch's own suites run green together in
isolation and together, and `.mlai/DECISIONS.md` already says acceptance is a
quiet-machine run, not a loaded one.

## 5. Follow-up: Rust and acceptance checks (2026-12-14)

Measured at `18d9e8a` with `427a704` as the baseline. No later exact-revision
full-suite result existed to reuse: the three runs in section 4 were loaded
readings, and `encode.rs` changed afterwards.

- Quiet full library run, once: `cargo test --lib --offline` — **1353 passed,
  5 failed, 15 ignored, exit 101** (45.7 s; load 4.4, 64% idle at start). The
  five failures were the atomic reconnect guard, both loopback transfer tests,
  `range_server_full_get_requires_complete_file` and
  `create_party_keeps_the_owned_browser_until_leave`. Every one of them, plus
  the range-server tests that failed in the preceding loaded run, passes when
  run serially in isolation (7/7).
- Same-condition baseline: the full suite at `427a704` failed **7** of 1372
  under the same quiet load — `a_request_for_the_whole_file_is_bounded_not_buffered`,
  two rendition tests, both Chrome launch tests and `bundled_runtime_is_loadable`
  (the worktree has no staged `libmpv.dylib`). The failure families overlap and
  shift between runs, so the parallel-suite flakiness predates M24B; no M24B
  regression was confirmed and no assertion was changed.
- Deterministic baseline re-run (2026-12-14, later): the same full-suite
  command at `427a704`, with the harness forced serial (`RUST_TEST_THREADS=1`
  via the worktree's `.cargo/config.toml`) and the worktree-local environment
  fixes in place (quoted fake-browser pid path, staged `mpv_runtime` dylibs),
  passes under a loaded machine — load 12.8 at start — with **1357 passed,
  0 failed, 15 ignored, exit 0** in 177 s (`baseline-serial-2143.log`). This
  confirms the parallel-suite failures are execution interference between
  paced tests, not defects in either revision; no assertion changed.
- `18d9e8a` fixes the one deterministic failure found: the fake Chrome stand-in
  wrote its pid with unquoted redirection, and the mandated T7 `TMPDIR` contains
  a space, so both launch tests saw an empty pid list. Quoting the path makes
  them pass under the T7 `TMPDIR`; assertions unchanged.
- `65fb1d7` restores the certification contract: smoke is exactly the default
  3 s fixture with `MP_PERF_MEDIA` unset, and every explicit input under 10 s is
  refused. `cargo test --lib -- media::encode`: 9 passed.
- Frontend and static checks at `18d9e8a`: `tsc --noEmit` exit 0, `eslint .`
  exit 0, `vitest run` 748 passed (62 files), `pnpm run build` exit 0,
  `cargo fmt --check` exit 0.
- R-205/R-206 stay AUTOMATED-ONLY and unverified: no owner-authorized second Mac
  or phone was available, so the two-device Tailscale run and the real
  phone-loses-Wi-Fi-mid-command run remain with the owner (steps in section 6
  below).
- Nothing was pushed; the batch stays local as in section 6.

## 6. Open

- Physical acceptance of a schedule edit between two packaged apps (and a DST or
  clock change) has not been run. R-205 stays AUTOMATED-ONLY.
- A real phone losing Wi-Fi mid-command has not been run. R-206 stays
  AUTOMATED-ONLY.
- The retry dedupe covers sequential retries, which is what a lost response
  produces, and the page sends one command at a time (`state.queue` in
  `app.js`), so two copies of one command are not in flight from a phone. Two
  independent clients replaying one id at the same instant is the only case not
  serialized; closing it would move id recording inside every effect arm.
- Push: every commit of this batch is local; `git push` still needs a
  `GITHUB_TOKEN` that is not the Keychain (see R-204).
