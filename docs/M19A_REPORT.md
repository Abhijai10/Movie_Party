# M19A — Social, watchlist, history and episodic playback closure

Branch `integration/m0a-baseline`. Audit target: the M8B, M9B and M12 surfaces as
they stood at `a0a2a30`. Baseline before any change: `cargo test --lib` 1236
passed / 0 failed / 15 ignored; `vitest` 651 passed.

The audit did not assume that a module or a committed screen means the
requirement was met. Five defects were found by reading the production paths and
proven with tests; the episodic sequence had only a cursor, so the media
transition was missing entirely.

## 1. Confirmed defects

| ID | Severity | What was wrong | Where | Proof |
|---|---|---|---|---|
| MP-087 | High | A guest's social edit never left the device. `broadcast_social` fed only `send_host_event`, which writes to the host's own broadcast channel; a guest has none. Recommendations, votes, history, share policy and playlists a guest created were therefore local-only, and the room never converged on them. The watchlist beside it already used the authenticated client→host channel, so the two surfaces disagreed. | `src-tauri/src/app_runtime/social.rs` (`broadcast_social`) | `host_guest_wiring::guest_social_edit_reaches_the_host` — fails with the client path disabled ("guest's recommendation never reached the host"), passes with it |
| MP-088 | High | Any device could advance the authoritative playlist: `advance_episode` had no role check, so a guest moved its own cursor and the room diverged. The same call also marked the selected episode watched, so choosing an episode counted as watching it. | `src-tauri/src/app_runtime/social.rs` (`advance_episode`) | `m13_group_runtime::a_guest_command_cannot_move_the_playlist_on`, `an_episode_is_not_watched_when_it_is_merely_selected` |
| MP-089 | High | Shared frames carried the owner's local path: every episode in every playlist, and every recommendation's `media_id`, left the device unchanged. Consent gates covered history and stats only. | `src-tauri/src/social/mod.rs` (`prepare_for_sharing`) | `social::tests::shared_frames_carry_no_private_source_handles` |
| MP-090 | Medium | Merging a peer's newer row replaced the whole row, so a redacted peer copy erased the handle of the device that actually owns the file — that device could then no longer play its own episode or open its recommendation. | `src-tauri/src/social/episodes.rs` (`merge_items`), `social/recommend.rs` (`merge_one`) | `m13_group_runtime::a_redacted_peer_row_never_erases_the_owner_s_handle` |
| MP-091 | Medium | "Schedule" on a shared watchlist row called the shell with the entry, and the shell ignored it: the button only switched screens. The form then offered the active party's film or an empty picker, so the user scheduled a different movie than the one they tapped and nothing said so. | `src/components/AppShell.tsx` (watchlist branch), `src/views/ScheduleView.tsx` (`movieSource`) | `watchlistContracts.test.ts` — "the shell carries the tapped entry into the schedule form", "the form prefers the watchlist pick over the active party's movie" |

## 2. What changed

**Guest→host social delivery (MP-087).** `broadcast_social` now mirrors
`broadcast_watchlist`: with a client present it sends the converged snapshot up
the authenticated client→host request channel, and the host fans the merged
result out. The host path is unchanged.

**Host authority and watched semantics (MP-088).** `advance_episode` refuses a
guest with `MP-EP-002` before it reads anything, so the refusal does not depend
on local cache state. Nothing is marked watched at selection. A new
`mark_episode_played(transition_id)` records the flag once the room is playing
that transition, and is idempotent per transition id. Advancing from `Ended`
(after the credits) is allowed; mid-episode advancement still requires the
whole roster ready.

**A real media transition instead of a cursor bump.**

- The announcement (`ServerEvent::EpisodeAdvance`) now carries an
  `EpisodeSourceIdentity` — episode id, ordinal, title, source kind, duration
  and a truncated SHA-256 of `(source_kind, media_id)` — plus a
  `transition_id`. The handle itself never travels.
- `Episode` stores that `source_fingerprint` at creation (`#[serde(default)]`,
  so existing rows keep loading and can only be matched on metadata).
- The host tears the old session down first (transfer worker, player event and
  render tasks, range server, player, track state, readiness, room back to
  `ReadyCheck`), then loads the episode it announced. The file the QUIC server
  serves is now behind a shared handle, so guests fetch the *new* manifest over
  the connection they already hold instead of reconnecting.
- Guests verify before anything is torn down: `verify_source` returns
  `Verified`, `MetadataOnlyMatch`, `Mismatch`, `Missing` or `Stale`, each with
  its own code (`MP-EP-010`…`MP-EP-014`). Only the first two let the guest
  follow; the rest leave the current session alone and say why. Duration can
  only ever weaken a verdict, never establish one.
- A guest that follows reuses the production load path (`guest_prepare_media`),
  then reports readiness through `set_ready`, which feeds the existing
  readiness consensus; the host starts playback through `host_play` (the
  distributed PLAY protocol) and only then marks the episode played.

**Privacy (MP-089, MP-090).** `SocialSnapshot::prepare_for_sharing` redacts
playlists and recommendations; the fingerprint stays so peers can still verify
an announcement. A merge never drops a handle this device already holds, in
either the episode or the recommendation path.

**Watchlist to schedule (MP-091).** The watchlist's "Schedule" action now hands
the tapped entry to the schedule form (`initialMedia`); the form's precedence is
explicit file pick, then that entry, then the active party's film. The plain
"Schedule" button on Home clears the pre-fill, so a stale pick cannot leak into
a later schedule, and an online entry with no local media id opens the form
unprefilled rather than pretending it has a file.

## 3. Disposition of the earlier unfinished work

| Requirement area | Disposition | Evidence |
|---|---|---|
| Chat authorization, ordering, deduplication, bounded history | Met at the frame layer: sender-bound envelopes, per-reaction validation, rate limiting, host refusal codes | `chat::tests` (reaction set, limiter), `m2_integration`, `host_guest_wiring` |
| Chat acknowledgement and reconnect | Met by the existing request/ack protocol; unchanged here | `quic` request/ack tests, `m3_*` suites |
| Delivery when a guest edits shared state | **Was not met — fixed** (MP-087) | `guest_social_edit_reaches_the_host` |
| Watchlist add/remove/vote/watched, conflict resolution, tombstones | Met | `watchlist::tests`, `storage::sqlite::tests` (round trip, tombstone, corrupt payload) |
| Offline edits and convergence after reconnect | Met | `watchlist::tests::offline_edits_on_both_devices_converge_after_one_sync` |
| Restart persistence | Met | `storage::sqlite` persistence tests |
| Schedule creation from the shared watchlist | **Was half met — the wire was missing** (MP-091). The schedule command, persistence and broadcast were fine; the button threw away the entry, so the form scheduled a different film. The tapped entry now pre-fills the form and beats the active party's media | `watchlistContracts.test.ts` "M19A — a watchlist entry pre-fills the schedule form", `create_and_broadcast_schedule`, `m4_closure` schedules suite |
| Continue-watching resumes the right source and position | Met: the record keeps source kind, position and display name; the resume path never re-opens a stored URL by itself | `continue_watching::tests` |
| Episodic advancement (host authority, source identity, teardown, readiness, coordinator start) | **Was not met — implemented** (section 2) | nine new tests (section 4) |
| Missing episode, entitlement difference, load failure, stale transition | Met as explicit refusals that hold the room | `a_missing_episode_and_a_stale_announcement_are_refused`, `record_transition_refusal` paths |
| Recommendations, voting, search, history and statistics respect consent | Met: history and stats gated by policy, playlists and recommendations now redacted, host relays only sender-owned records. Search is a local SQLite index over the device's own view, so a peer's search cannot see a row another device never shared | `prepare_for_sharing`, `retain_owned_by`, `a_device_that_shares_nothing_sends_nothing`, `reindex_social` |
| Deletion and tombstone propagation, statistics recalculation | Met by the existing tombstone/merge rules; the search index follows them (a deleted row is purged on the next rebuild) | `watchlist`/`social` merge tests, `search_index_drops_a_deleted_recommendation` |
| No sensitive browsing data in what is shared | Met after MP-089: titles, order, votes and lengths travel; paths and provider handles do not | `shared_frames_carry_no_private_source_handles` |

## 4. Checks run on the final tree

- `cargo test --lib --offline -- --test-threads=1` — 1248 passed, 0 failed, 15 ignored (baseline 1236; +12 new).
- `cargo test --offline --test host_guest_wiring -- --test-threads=1` — 3 passed.
- `cargo fmt` and `cargo clippy --offline --all-targets` — exit 0.
- `npx vitest run` — 653 passed (54 files); `npx tsc --noEmit` — 0; `npx eslint . --max-warnings=0` — 0; `npm run build` — 0.

New tests: `social::tests::shared_frames_carry_no_private_source_handles`,
`a_device_that_shares_nothing_sends_nothing`; `episodes::tests`
(`a_source_fingerprint_identifies_the_handle_without_shipping_it`,
`an_announced_episode_verifies_against_the_copy_this_device_holds`,
`duration_alone_never_establishes_identity`,
`only_a_verified_or_metadata_match_lets_the_receiver_follow`);
`m13_group_runtime` (`an_episode_is_not_watched_when_it_is_merely_selected`,
`a_guest_command_cannot_move_the_playlist_on`,
`an_advance_announcing_a_different_copy_is_refused_before_any_teardown`,
`a_missing_episode_and_a_stale_announcement_are_refused`,
`an_advance_from_a_member_that_is_not_the_host_is_dropped`,
`a_redacted_peer_row_never_erases_the_owner_s_handle`);
`host_guest_wiring::guest_social_edit_reaches_the_host`.
`watchlistContracts.test.ts` gained "the shell carries the tapped entry into the
schedule form" and "the form prefers the watchlist pick over the active party's
movie" (+2, hence 653).

Note for future tests: `AppRuntime::new()` stores the identity seed in the macOS
keychain, which blocks forever in a headless run. Loopback tests use
`new_with_key_store_for_test(FakeKeyStore)`. That was the cause of a "hung" test
run during this batch, not a deadlock in the new code.

Search is audited, not changed: `social/search.rs` ranks and facets over the
SQLite term index in `storage/search.rs`, and the runtime rebuilds that index on
every social view rebuild, so a deleted row is purged. `cargo test --lib search`
— 19 passed, plus `search_index_drops_a_deleted_recommendation`, which searches
a live recommendation, removes it and asserts the tombstone survives while the
hit does not.

## 5. What is not verified

- **Two physical devices.** Everything here is in-process: one host runtime and
  one guest runtime over a loopback QUIC listener. No phone, no second Mac.
- **Automatic next-episode after the credits.** The host may advance from the
  `Ended` room, but nothing fires it automatically on end-of-media; a person
  chooses. No timer was added.
- **Starting playback without a host action.** After the host loads the episode
  it attempts `host_play`; if guests are not yet ready the PLAY protocol refuses
  and the room waits for the host's Play, exactly like every other start. There
  is no auto-start on the last readiness vote.
- **Playing an episode the guest does not own.** That guest reports `Missing`
  and the room holds. There is no fallback transfer of the host's file for an
  episode the host did not serve at bind time other than the swap described
  above.
- **What the fingerprint proves.** It identifies the source *handle*, not the
  bytes: swapping the file behind an unchanged path is not detected. The
  duration tolerance catches a different cut only when the lengths differ by
  more than two seconds.
- **Search relevance.** No judged query set exists for local search, so no
  recall@k or nDCG number is reported for this batch; search consent is covered,
  ranking quality is not measured.
- **The schedule prefill in a browser.** `ScheduleView` and the watchlist rail
  need the Tauri runtime; the web build shows the "This preview is the web build"
  gate at every width, so the pre-fill is pinned by a source-contract test and a
  type check, not by rendering it at 390 px and 1280 px.

## 5. Follow-up — the end of an episode now moves the playlist on

The follow-up request was specific: the earlier batch ended episodic playlists
only by an explicit cursor command; nothing moved to the next episode when a
file finished. Every piece below the decision existed (announcement, session
teardown, manifest, readiness, the transition's play step) and was unit-tested;
nothing connected the end of a real file to it.

Confirmed defects, in the order the real test found them:

1. **No end-of-media hook.** `apply_end_of_media` marked the room `Ended` and
   stopped; no code path announced or loaded the next episode. The player event
   loop now captures the finished `(playlist_id, episode_id)` and, after the
   state lock is released, spawns `advance_episode_after_end_of_media` — the
   poll loop it replaces is the one that just ended.
2. **`Ended` is terminal.** The room state machine has `(_, End) => Ended` with
   no exit, so a correct advance still left the room unable to run anything.
   `LocalSyncCoordinator::begin_new_session` (`sync/local.rs`) resets the
   positions and readiness of the new session and emits `ReadyCheck`;
   `end_session_for_episode_transition` calls it.
3. **The next source was never opened.** The host "loaded" the episode without
   creating a player, so it could never honestly report ready and nothing could
   render. `open_host_source` (`app_runtime.rs`) now creates the player, opens
   the file, re-attaches the remembered native surface and installs it into the
   playback runtime.
4. **Commands kept going to the retired player.** `RoomPlayback::install_native`
   refuses a second native install while a backend is attached, so after a
   transition every command still hit the closed player and the first resume
   wrote a sticky `MP-MEDIA-001 player unavailable`. `end_session_for_episode_transition`
   now detaches the playback runtime; the next `install_native` binds the new
   player.
5. **The transition's readiness gate had no host vote.** The gate waits for
   every participant; the host never voted after the transition reset its
   readiness, so the room could never start without a person pressing Start.
   The host now records the readiness `set_ready` would record, and only when
   `local_media_genuinely_ready` says its own source really is loaded. The
   window widened from 20 s to 45 s because a guest's honest vote waits for its
   own source, not for the host's local open.

### Evidence

`src-tauri/tests/real_episode_end_to_end.rs` (macOS, bundled libmpv, the
shipped player and the real room; both devices use `FakeKeyStore`, so the test
never touches the OS keychain): a three-second clip is played to its end in the
shipped player, with a guest in the room. After the last frame nothing is
commanded. The test asserts the announcement names episode two and quotes the
finished episode, the room leaves `Ended`, the host opens the next source, and
the transition is not refused; the M19A follow-up extends it to episode two
reaching `Playing` on both peers, its position advancing, the launch leaving
`Loading`, a single advance, and selection not marking the episode watched.
That two-peer extension now runs unquarantined and passes (MP-098, root cause
and evidence below). On this tree: `cargo test --test
real_episode_end_to_end` 1 passed; `cargo test --lib` `1270 passed; 15
ignored`, 0 failed; `cargo clippy --lib --tests -- -D warnings` clean.

### Open, named honestly

- **MP-098 — playback after the transition: closed (four stalls).** (1) The
  launch and watched flag were completed synchronously after `host_play`, which
  merely schedules the commit and returns while the room is `ReadyCheck`; they
  now complete in the scheduled commit (`on_guest_play_ready`), so
  `LaunchPhase::Playing` lands only when the room really plays, and the watched
  flag still cannot be earned by selection. (2) `follow_host_episode_transition`
  judged the guest's reload by the sticky `snapshot.error`: any earlier
  `MP-MEDIA-001` recorded `MP-EP-018` even though the media and player were
  genuinely present, so the guest never voted ready for the new session. It now
  reads `local_participant.media_ready`. (3) The new episode started at the
  previous episode's end — measured play target 3000 ms for the 3 s fixture —
  because `end_session_for_episode_transition` reset the coordinator but not the
  runtime position; it now resets `sync.position_ms` and the canonical anchor.
  (4) The guest's replacement player was opened headless: the Cinema surface
  arrives with the view before the guest has any player, so
  `attach_native_video_surface` dropped it as `MP-MEDIA-008`, and
  `guest_prepare_media` never attached it to the player it built. libmpv then
  decoded no frames — the room reported `PLAYING` while the guest player sat at
  0 ms. The surface handle is now remembered when no player exists, and the
  guest attaches it to each new player exactly as `open_host_source` does on the
  host. Measured after the fix: the guest player advances and reports
  `COMPLETED` at 3000 ms, the room leaves `Ended`, and both peers pass the
  two-peer regression. Product fix `af2ff69`; regression `e617ad4`.
- **Watched flag.** Selection never marks an episode watched. The marker now
  runs from the commit that starts playback, which is the first moment the room
  is really `PLAYING`; the end-to-end test asserts both halves (not watched at
  selection, watched once the transition plays).
- **Native surfaces.** The watchlist → schedule rail, the native schedule
  surface and the guest's episode panel were not rendered in a browser or the
  packaged app (project rule: no keychain, no installed browser). The prefill
  and contract are pinned by `src/views/watchlistContracts.test.ts`; the native
  screens remain unrendered.
- **Physical devices and providers.** Unchanged from §4: no second physical
  device, no provider accounts.
