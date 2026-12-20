# M32B amendment — Discovery, source resolution and watching history

**Conditional go for the verified local workflow.** Started from
`c4c507a47473e6b364d0bfecb2c914535c4be519` (#15). No changes to provider
authorization, Browser Mode consent, transport, synchronization, dependencies
or CI. The local fixtures used synthetic catalogue/media records and no
actual provider accounts, installed browsers or third-party playback.

## Catalogue and choices

| Requirement | Implementation and evidence |
|---|---|
| Keep regional discovery and credit the sources | Existing TMDB multi-search, explicit region, same-region bounded cache, visible TMDB with linked attribution and JustWatch credit. Offer classes remain distinct: subscription, ad-supported, free, rental and purchase, independently selected by type plus provider ID. |
| Normalize title and episode, not compatibility | Movie vs TV IDs stay separate. An optional TV episode input checks TMDB's response for the requested series (where present), season, episode and distinct episode ID. Its availability request is **season scope** and labelled accordingly; the app does not substitute a series result when episode lookup fails or infer that one episode is included. |
| Order connected providers only with evidence | Source priority reads an explicit connection state, not provider brand, pairing, capability, prior browser opening or membership. Current P3 does not link subscription accounts, so the backend reports unknown and the app keeps provider order with no invented badges. A synthetic known connected provider ranks first. |
| Resolve safe links and keep Cinema first | A returned TMDB listing must be TMDB itself and match the selected movie/series and optional season, and it is labelled a catalogue listing. It is never treated as a provider playback link. Browser-only offers ask the viewer to find the exact title/episode on the official service and use their own access. No exact play URL is guessed from TMDB metadata. A verified saved provider title can be opened by separate explicit action, using the public canonical title/episode from the local record, never a website supplied by the UI. Public YouTube still uses the exact pasted or saved video, subject to existing official-player verification. Purchased/rented catalogue offers are not presented as public embeds. |
| No catalogue dependency for normal file or link playback | Local file and checked direct MP4 stay separate source actions. Explicit eligible public YouTube input remains visible without a catalogue response. Missing key, malformed/offline, rate limited and stale states are reported distinctly. Manual rooms stay separate from video-link resolution. No automatic Chromium/system browser launch. |

Primary metadata references: TMDB's [movie watch providers](https://developer.themoviedb.org/reference/movie-watch-providers), [series watch providers](https://developer.themoviedb.org/reference/tv-series-watch-providers), [season watch providers](https://developer.themoviedb.org/reference/tv-season-watch-providers), [episode details](https://developer.themoviedb.org/reference/tv-episode-details), and [attribution FAQ](https://developer.themoviedb.org/docs/faq). The availability endpoints disclose regional listings, not provider playback URLs, connected-account entitlement or each episode's playable state.

## Correct Continuation routes

| History source | Outcome |
|---|---|
| Native local file | New interrupted records keep the file locator separately from the stable content identity. Home submits only the record ID, and the backend resolves the saved path, checks it still exists and verifies the current manifest against the expected media identity before any room is created. Older path-only records can open their known path but have no recorded content fingerprint. An older record with only a hash and no known path no longer claims to be resumable. |
| Direct progressive video | No URL is retained. A newly pasted authorized MP4 must match the saved content and duration under the existing #11 verifier; it is not treated as a site or local file. |
| Public YouTube | Canonical exact video identity, including when reading legacy provider rows with real saved YouTube selection identities. A distinct **Check saved video in Cinema** action verifies the iframe again; does not claim to restore the old position. |
| Website | Starts an explicitly manual room, never sends a website to the native MP4 form or opens it as an effect. Credential-bearing, query-dependent or non-shareable addresses are not retained/guessed. A pure manual website room exposes no playback position so there is no synthetic record or numerical resume for it. |
| Named provider title / episode | Exact recognized canonical identity retained, including a genuine episode selector. Opens the saved official title only by explicit action, outside the app, without promising account status, playback, synchronization or position restoration. Legacy unverified title-only records do not manufacture a URL. |

A duration-relative finish/resume test avoids classifying a short, materially
unfinished video as complete simply because it is under two minutes. The
SQLite schema and older valid rows are preserved. Provider history and manual
fallback remain independent of every real account, access and device gate.

## Verified locally and still open

- pnpm 11.10.0 frozen/offline install, strict ESLint, 871 Vitest checks
  across 78 files, TypeScript and production Vite build passed. The unchanged
  budget is 753.6/760 KiB JS, 153.8/160 KiB CSS, and 39.5/128 KiB largest
  other asset. Synthetic TMDB requests and rendered React panels covered
  lookup isolation, episode/season identity, offer distinctions, known
  priority and independent video entry without metadata.
- Rust 1.98.0 formatting, locked offline Clippy (workspace, all features
  and targets, warning denial) and 19/19 focused history checks passed.
  The native fixture uses a real test file and SQLite state, and verifies
  replacement rejection before publishing any room. The complete locked
  serial workspace passed **1,582 tests** with 0 failures and 16 explicitly
  ignored in 28 harness summaries. The existing native macOS libmpv,
  authorized range/timeline, room and call fixtures passed; ignored are
  15 browser tests and the multi-hour soak. Windows-only test gates were
  not eligible here. A subsequent fixture-only Windows path spelling keeps
  the Unix Mac case identical; the final focused history and strict Clippy
  were re-run after that adjustment.

Real TMDB credentials/live-data smoke, provider entitlement/deep-link behavior
on installed platforms, actual Chrome/Edge/Safari and physical two-device
acceptance are not claimed. Same title/episode and user entitlement must
still be confirmed on the provider; this checkpoint does not implement
subscription linking or arbitrary site playback. No installer, hosted CI,
push or prompt #17.
