# A1 — room and playback ownership (prompt #10)

Baseline: local main `6b270f83261920ce1742ae719a50c91a4dccc224`.
The [same-stage lifecycle closeout](A1_CLOSEOUT_REPORT.md) records the later
fixes and measurements separately; gate counts below are for this first A1 pass.

Scope: internal boundaries and existing routes only. No new player, provider
access, platform dependency, external infrastructure or release artifact.

## What changed and how it is verified

| Original requirement | Production implementation and evidence |
| --- | --- |
| 1. Domain boundaries | `app_runtime` keeps room admission and owns the resource handoff; `sync::local::LocalSyncCoordinator` still owns decisions and the clock; `playback::RoomPlayback`/descriptor registry execute through one runtime adapter. `providers::session` wraps the existing managed driver. QUIC, storage, transfer/cache, chat and call remain their current production implementations, not duplicate services. The [ADR](architecture/adr/ADR-0010-room-playback-ownership.md) records the boundaries and lifetimes. |
| 2. Unified playback | Replaced FIFO completion (which removed the very command it later tried to settle) with exact command/adapter-generation receipts. Host and guest delayed callbacks retain the committed ID and a room/media scope. Managed, iframe and companion routes no longer get classified as one another. Staged routes cannot report playable capabilities; the old `PlaybackView::from_runtime` operational fallback and unused runtime queue are gone. Retained local file preparation and emergency pause are intentional, not an alternative canonical authority. Bounded queue, expiry, duplicate and out-of-order tests cover the receipt transitions. |
| 3. Provider session interface | The desktop factory creates one owned session. Chooser and room orchestration use that handle for lifecycle, destination verification, tab identity/readiness/evidence and capability/command ownership. The managed driver gives generic canonical commands their observed result. Selected-provider/chooser preparation still uses explicit legacy CDP page/document drivers for exact before/after verification, not a second engine; do not infer implementation of a new WebView, browser or provider. |
| 4. Concurrency and supervised tasks | Browser polling/effects take ownership under a short lock, make driver calls without it, and revalidate current route, room, browser and chosen source before applying facts or errors. The generic borrower has an 8 s deadline; the pending receipt window is 30 s; the old owner alone drops its resources. A weak runtime reference in the stored sink avoids a self-retaining adapter/runtime cycle. Pending schedule snapshots now copy the already-durable result instead of listing SQLite schedules under the room lock. The native surface path and other infrequent disk/driver calls need separate contention evidence. |
| 5. Frontend snapshots and calls | Kept one AppShell snapshot reducer and one room-scoped WebRTC call owner. A provider invalidation now cancels the narrower playback intent without changing the call's room generation. Read, event and command ordering tests, browser-route/cinema scope fixture and provider refusal with a still-connected logical call check the boundaries. No unmeasured high-frequency split. |
| 6. Verification | A1 regressions exercise current and stale receipts, stale polling, bounded queue/expiry, adapter swap, iframe/serial settlement, provider failure preserving room/call/chat, scheduling invalidation and persisted schedule snapshots. Run the existing room/forwarder/creation/cancellation/native/rendition/reconnect tests in the gate below rather than inferring correctness from source. |

## What remains genuinely open

- **Automatic browser opening is an outstanding product defect.**
  Host `lib.rs::create_owned_party` generic website setup starts managed
  Chromium before publishing the room, and `lib.rs::launch_generic_link`
  is the existing dedicated-browser route. The selected guest worker calls
  `app_runtime/provider_room.rs::open_guest_provider_if_needed`, which
  can start a managed session without that guest choosing external playback.
  `youtube_driver(false)` is a separate explicit fallback handoff, not proof
  that silent launches elsewhere are fixed. Keep the authorized in-app path,
  no silent external fallback, and explicit compatibility behavior as
  P1–P3 acceptance. This prompt did not implement those routes.
- **Not a full shared-mutex/worker census closure.** Existing local staging
  and native surface code still has platform calls under state lock. Keep
  handler-specific process deadlines/cleanup checks; an all-worker
  supervision primitive and repeat-room RSS/handle soak are not claimed.
- **Legacy, but purposeful.** Native file preparation/initial positioning and
  selected document emergency pause are not ordinary host commands. Their
  retirement/isolation is recorded; these paths remain until a verified
  replacement exists. Provider-specific, companion and iframe observations
  still have distinct drivers; none owns canonical room timing. The existing `playback::commands` module
  remains a Tauri IPC façade that calls AppRuntime; the core contract,
  runtime/session, adapter and provider owner do not depend back on AppRuntime.
- **Evidence limits.** Actual paid provider, installed browser/extension and
  packaging checks; physical two-device/Tailscale, phone camera/mic call
  and browser-view transitions; cross-platform and hosted CI remain separate.
  No protected service or owner browser/profile/account was used.

## Local verification

- Mac Apple Silicon/T7; Rust 1.98.0, one offline build worker. `cargo fmt
  --all --check` and `cargo clippy --locked --all-targets --all-features --
  -D warnings` passed. Core dependency and obsolete-path checks passed.
- `cargo test --locked --workspace -- --test-threads=1`: **1,558 passed,
  0 failed, 16 ignored** across the workspace. Loaded the existing bundled
  libmpv and the owned 640×480, 12-second rendition fixture from T7. The
  test build reported an example-only macOS linker warning for duplicate
  `__EMBED_INFO_PLIST`; the build exited successfully. The example was not
  launched. Ignored cases and platform-only omissions are not passes.
- Nine targeted A1 tests passed, plus both previously failing provider cases
  after updating their obsolete room-generation assertions. The initial
  library run had 1,425 passes, 2 failed expectations and 15 ignored. The
  two failed assertions demanded rotation of the whole room when the player
  lost readiness. The replacements require the playback epoch to move and
  the room generation to stay stable while preserving prior readiness,
  pending-control, timeout and EOF checks.
- Node 26.7.0 / pnpm 11.10.0: dependency install offline with frozen lockfile,
  strict lint, 75 suites / 860 tests and production build all passed. JS
  778,066/778,240 B; CSS 157,445/163,840 B; largest budgeted asset
  40,404/131,072 B. Existing Vite chunk-size advisory is not a budget miss.
  All four declarations are version 0.9.10. Relative documentation links
  and Git whitespace checks passed.
- Exact source was checked locally before the docs-only result entry. No
  hosted workflow, release packaging or remote write was requested for A1.

### Representative actual local entry points

- isolated room creation/leave and owned process release: `create_party_keeps_the_owned_browser_until_leave`.
- room/transfer resource release: `guest_fetch_media_owns_session_and_leave_releases_everything`.
- reconnect ownership: `reconnect_reuses_single_session_worker`.
- pending play with exact rendition: `m33a_play_waits_for_exact_rendition_proof_and_readiness_in_either_order`.
- native playback: `bundled_libmpv_plays_pauses_seeks_real_video`.
- native surface: `bundled_libmpv_renders_onto_real_calayer_through_production_player`.
- real episode transition: `the_end_of_a_real_episode_advances_the_room_on_its_own`.
- fast room reuse: `s11_host_leaves_and_opens_a_new_room_immediately`.

No installed Chrome/Safari, real provider login, physical peer/device/camera,
cross-platform CI, or 24/7 resource soak was exercised. The browser matrix and
gated runs stayed excluded. For traceability the ignored cases below are
recorded as ignored, not failed or passed.

```text
app_runtime::youtube::tests::real_managed_chrome_fallback_hands_back_to_single_iframe_driver
providers::chrome::tests::real_chrome_follows_active_tabs_and_detects_closed_targets
providers::chrome::tests::real_chrome_launches_and_evaluates_cdp
providers::chrome::tests::real_chrome_profile_storage_survives_managed_close_and_relaunch
providers::chrome::tests::real_youtube_provider_sync_uses_chrome_cdp
providers::generic_browser_matrix::scenario_01_real_html_video_plays_pauses_and_seeks
providers::generic_browser_matrix::scenario_02_multiple_elements_need_an_explicit_choice
providers::generic_browser_matrix::scenario_03_replacement_media_invalidates_the_old_token
providers::generic_browser_matrix::scenario_04_cross_origin_frames_are_not_reached_into
providers::generic_browser_matrix::scenario_05_a_direct_media_url_is_a_player_of_its_own
providers::generic_browser_matrix::scenario_06_hls_is_reported_by_what_this_browser_can_play
providers::generic_browser_matrix::scenario_07_an_advert_swap_is_a_new_generation_not_a_seek
providers::generic_browser_matrix::scenario_08_live_like_content_is_unseekable_and_honest
providers::generic_browser_matrix::scenario_09_navigation_leaves_the_old_page_commandless
providers::generic_browser_matrix::scenario_10_unsupported_players_are_reported_not_guessed
sustained_playback_is_bounded
```
