# M32B: Movie and TV discovery, browser handoff, and streaming resume

Original prompt **05 / 21**. This change starts from the M32A follow-up at
`dd8c59820eadc114ceec47b117318d799cdb54a3`. It does not begin prompt 06.

| Prompt unit | Implemented | Evidence and limits |
| --- | --- | --- |
| 1. Search and availability | Shares the watchlist's TMDB search transport and existing Home/Settings credential resolution. Debounced movie/TV search keeps media type, ID, title, year and approved poster separate; availability uses the selected local region and five independent offer categories. Maps known product IDs and names, not channel add-ons, a similar-looking brand, or a non-India Hotstar catalogue for the India adapter. The local device remembers region; non-sensitive metadata cache is bounded and in memory. Empty, capped, absent credential, unauthorized, offline and stale states stay distinct. TMDB and JustWatch credits are visible. | `tmdbDiscovery.test.ts` exercises ambiguous title/type, region, all categories, mismatched IDs, transient absence, stale and throttled responses, empty data, and cancellation. [TMDB multi search](https://developer.themoviedb.org/reference/search-multi), [movie providers](https://developer.themoviedb.org/reference/movie-watch-providers), [TV providers](https://developer.themoviedb.org/reference/tv-series-watch-providers), [attribution](https://developer.themoviedb.org/docs/faq). No live account or catalogue was queried. |
| 2. Normal and manual routes | The normal Streaming path is Find title → Choose service → Open → Confirm detected title → Create. A secondary disclosure keeps the observed-tab and direct provider URL workflow. Local Movie and Third-party Link stay separate. Existing diagnostics/advanced controls stay available without exposing IDs on the primary screen. | `StreamingPartySetup.tsx`, `CreatePartyView.tsx`, `ProviderContentChooser.tsx`. Dedicated inputs to the existing isolated Chromium fixture are retained for the final hosted pass. |
| 3. Real handoff and pause | Only an explicitly selected official provider opens. Its legitimate title search or landing page is used if an approved exact canonical URL is not known. The provider listing is informational; TMDB IDs are never turned into playback URLs. Production commands bind the detected playable identity to the selected tab and document. A requested pause alone earns no credit; the runtime needs a matched acknowledgement and observed paused media, or asks for manual pause. | `guided_setup_refused_pause_cannot_create_a_room`, `guided_navigation_cancels_confirmation_and_allows_a_new_title`. Scoped synthetic companion -> real runtime commands; no installed browser or physical sign-in. |
| 4. Party and guests | A host binds the canonical title and episode to the real room, checks authorization, current document/readiness and exact source; identity is rechecked before committing room creation. A guest retains their chosen local provider route, uses their own access, and the room rejects a same-title/duration but different episode. Local readiness, separation from peer readiness, explicit gesture/manual options, unseekable source guidance, tab closure, and targeted reopening stay visible. Reopening an active host provider does not change its route or title. | `same_series_title_and_duration_do_not_verify_the_wrong_episode`, matching/reconnect and coordinator tests, previous Chrome→Edge real runtime fixture over local QUIC. Provider policy, real ads, account restrictions and regional catalogue access are not represented by simulated timelines. An obvious interruption can invalidate readiness; there is no promise to classify every ad. |
| 5. Viewing and recovery | Native local and official YouTube embed/fallback remain unchanged. Protected-provider playback stays in its legitimate browser; room play/pause/seek, readiness, chat, calls and retry controls remain in Movie Party. Setup never automatically plays a provider or tries to capture video; no overlay claim. | Existing suites preserved, plus scoped hosted fixture. Owners must validate actual provider/player behavior, extension permissions and Safari separately. |
| 6. Continue | Restore the recorded canonical provider path through its configured browser, not the generic URL player. Check the exact episode and observed duration, then verify the actual paused playhead before initializing the room. Temporary signed media, credentials, unknown and legacy-ambiguous provider URLs are not restored or newly stored. Missing local media continues to report unavailable. | `provider_history_keeps_public_episode_identity_and_refuses_unverified_links`, `guided_resume_observes_exact_episode_and_seek_before_creating_real_room`, `a_local_file_resumes_only_while_the_file_is_there`. Real runtime and in-memory DB + QUIC, simulated provider reports. |
| 7. Tests | All ten existing Chromium media scenarios unchanged. Existing disposable hosted frontend fixture adds ambiguity, region, offer types, rate limit, explicit browser handoff, readiness, closure/reopen, canonical creation and manual fallback. Runtime tests cover valid matching, refused pause, changed document and wrong episode; the frontend IPC contract verifies the provider-specific commands and their exact arguments. | See local result below. The final hosted fixture has not run; no browser/profile/Keychain was opened by this work. |

## Local verification

- Frontend: 851 tests in 74 suites; strict ESLint, TypeScript, Vite production
  build, and unchanged frozen offline lockfile. All four version declarations
  agree at 0.9.10. Bundle limits passed: 759.68 KiB JS / 152.45 KiB CSS /
  39.46 KiB largest measured media/font (limits 760 / 160 / 128 KiB).
- Rust 1.98.0: format, serial locked workspace tests and workspace Clippy
  (`--all-targets --all-features -- -D warnings`) all passed. 1528 tests passed,
  0 failed, 16 existing ignored, with 18 standard no-bundled-media CI
  exclusions. All three focused guided playback cases ran and passed, including
  stale connection authority. There is an existing nonfatal macOS example
  linker warning about an embedded Info.plist symbol.
- Attributions are local. The disposable Vite check served three fixture
  paths and transformed four source/fixture modules; browser matrix script
  syntax passed. All ten existing Chromium media scenarios listed successfully
  but were not run, and no UI pixels are claimed. No installed app, actual
  browser, provider credential, profile or Keychain was accessed.

## Acceptance status

**Local coding gate verified; installed/live and hosted gates pending.** The owner
deferred hosted CI to project end. Their physical acceptance should use
disposable accounts/scenarios where practical: supported browser pairing and
permissions, regional access, a genuine title plus episode, normal sign-in or
access prompts, normal ad progression, autoplay gesture, unavailable/unseekable
sources, tab close/reopen, and two-device playback readiness. Safari requires a
properly signed containing app and a real supported installation; the test
fixture does not validate it. No time, access, entitlement, or exact URL is
implied by availability metadata. No newer numbered prompt has been started.
