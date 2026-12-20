# P3 — Connected Services and authorized playback

**Verdict: conditional go for the locally verified workflow below. No-go for
shipping connected subscription accounts or claiming certified desktop player
support.** Product names and public watch offers describe availability; neither
establishes subscriptions, permissions or playable editions.

## Current primary evidence and integration decision

| Service | Official path and limits | Movie Party decision |
|---|---|---|
| Netflix | [Computer browser requirements](https://help.netflix.com/en/node/30081), [Mac](https://help.netflix.com/en/node/55764) and [Windows](https://help.netflix.com/en/node/23931) identify Netflix-controlled watch environments. Customers sign in with Netflix and use titles allowed by their plans, device and catalog. | No documented public partner playback authorization, purchasable app entitlement token, desktop embed or control interface was identified for this project. Open the official site deliberately; the user finds the exact title there. |
| Prime Video | [Prime desktop requirements](https://www.primevideo.com/help?nodeId=GUX9FYHU5D8LC9EJ) list supported browsers and first-party apps. [Login with Amazon](https://developer.amazon.com/docs/login-with-amazon/customer-profile.html) describes customer identity/profile, not Prime Video rights. [Prime Video Slate](https://videocentral.amazon.com/support/welcome-to-prime-video-slate) describes rights-holder content publishing, not client playback authorization. | Browser only here, with first-party entitlements, subscription tiers and rental/purchase handled externally. A catalog entry or login grant never becomes an authenticated playback route. |
| JioHotstar | [JioHotstar terms and supported environments](https://secure-media.hotstar.com/web-assets/prod/terms-production_IN.html) describe first-party web/app access, device constraints, plans and geographic rights. [Official regional announcement](https://www.jiostar.com/news/jiohotstar-launches-globally-taking-a-new-streaming-experience-to-audiences-across-the-uk-canada-and-singapore/) documents regional expansion, not uniform availability. | No authorized third-party desktop account linking, embed or control agreement was identified here. Use the official site independently where available; no region or player compatibility claim inside Movie Party. |
| YouTube | The [IFrame Player API](https://developers.google.com/youtube/iframe_api_reference) exposes player state and control for eligible embedded videos; [embedded-player requirements](https://developers.google.com/youtube/terms/required-minimum-functionality) govern client identity, native controls and visibility. [YouTube Data API OAuth](https://developers.google.com/youtube/data/guides/authentication) applies to authorized account data/actions, not subscription-video access. Only the owner/provider decides whether a video is embeddable; the API reports gesture and playback restrictions. | Existing official embed only. An exact public video URL can enter the app's player-check flow without starting Chrome. It must emit current, paused, usable observations before publication. This path does not link a Google account or handle payments, private media or account-required playback. Runtime fixture verification is not a certification of real desktop IFrame acceptance. |

External requests above were public documentation reads only, not a provider
account, player, API key or viewing attempt. No SDK absence is generalized
to capabilities a provider might make available under a separate agreement.
Rights, DRM, account switching, MFA, supported devices, stream limits,
advertisements, rentals and regional permissions remain provider decisions.
The [TMDB Movie](https://developer.themoviedb.org/reference/movie-watch-providers)
and [TV](https://developer.themoviedb.org/reference/tv-series-watch-providers)
watch-offer responses are region/category discovery with JustWatch attribution,
not canonical playable URLs. The app does not derive service video IDs from TMDB.

## Requirement mapping

1. **Feasibility and platforms.** See the primary references and named
   platform rows below. No demonstration of entitled subscription playback
   or a cross-provider auth/SDK agreement.
2. **Connected Services UI.** The Settings tab shows the provider identity and
   actual route: eligible YouTube embed (no sign-in) or external browser only.
   The initial state says no accounts are linked. An explicit official-site
   button neither reads sign-in status nor displays a linked/connected badge.
   No simulated Connect, Reconnect or Disconnect operations. Account settings,
   money and true sign-out remain on the provider's site; Playwright/hosted
   interactions were not run here.
3. **Persistent auth.** No provider accounts are linked, no app-issued auth
   token, persistent credential store, profile import, logged sign-in or
   mobile credential channel added. There is nothing to auto-reauthenticate
   or sign out of in this surface. Existing browser setup/reset code predates
   this change and does not sign off a provider integration. Neither it nor
   any owner browser or credential store was opened or modified during P3.
4. **Discovery and playback.** Existing TMDB query/region and subscription,
   free/ad, rent/buy distinctions retained. An external provider offer can be
   selected without opening anything; the explicit official-site button
   opens the provider homepage, not an invented deep link. Users confirm
   the actual title/episode on the site. Separate action creates a P2 manual
   room. Eligible YouTube requires a user-supplied exact link, not a guessed
   search result. No connected-service prioritization is applicable when
   there are no authorized connected services; old saved positions aren't
   silently applied to an external route.
5. **Room and policy.** Main-window owned YouTube preview creates the normal
   session but starts unready. The IFrame must match room, current lease and
   video ID, emit public metadata and a paused usable finite timeline, and
   publish through the existing room authority. Canonical confirmation then
   transfers to the regular IFrame adapter; refreshing the lease requires
   the existing Ready checks again. A guest must verify independently.
   A denied embed, blocked autoplay, invalid response, mismatched timeline
   or unfinished preview must not grant Ready. Existing controls and ad
   behavior are not replaced; no app purchase action or content transfer.
6. **Fallback.** No automatic browser launch. Choosing a provider offer, an
   invitation, the IFrame failing, and starting either direct-link or local
   playback do not open a browser. The explicit official-site action uses a
   known provider URL (optional validated public YouTube watch link), not a
   managed account profile. Manual website rooms use their pre-existing
   chat/call/Privacy roles and do not sync, assert entitlement or import
   address data from participants.
7. **Acceptance.** Results below are capability decisions and fixture evidence,
   not certification of a named service on installed hardware.

## Provider-by-platform acceptance matrix

**E** = documented external first-party site only, not operated or tested here;
**F** = automated loopback/typed IFrame observation only;
**U** = no installed product or entitled service evidence;
**—** = not provided in Movie Party.

| Provider / platform | Account auth | Restart persistence | Catalog | Exact opening | Live video | Position | Play/pause | Seek | Sync | Chat/call | Disconnect/cleanup |
|---|---|---|---|---|---|---|---|---|---|---|---|
| Netflix macOS | E | — | TMDB fixture + E | user finds on E | E/U | — | E/U | E/U | manual only | P2 fixture | site sign-out E; no linked state |
| Netflix Windows | E | — | TMDB fixture + E | user finds on E | E/U | — | E/U | E/U | manual only | source/U | site sign-out E; no linked state |
| Prime Video macOS | E | — | TMDB fixture + E | user finds on E | E/U | — | E/U | E/U | manual only | P2 fixture | site sign-out E; no linked state |
| Prime Video Windows | E | — | TMDB fixture + E | user finds on E | E/U | — | E/U | E/U | manual only | source/U | site sign-out E; no linked state |
| JioHotstar macOS | E | — | regional TMDB fixture + E | user finds on E | E/U | — | E/U | E/U | manual only | P2 fixture | site sign-out E; no linked state |
| JioHotstar Windows | E | — | regional TMDB fixture + E | user finds on E | E/U | — | E/U | E/U | manual only | source/U | site sign-out E; no linked state |
| YouTube macOS | no app login | — | TMDB fixture; user supplies URL | F | U | F | F | F | F | F chat, existing call path; no physical call/video | F fresh lease and room teardown; no linked state |
| YouTube Windows | no app login | — | same source | U | U | U | U | U | U | U | no linked state; platform U |

The macOS YouTube **F** for controls refers to pre-existing IFrame/adapter
fixture coverage, not new live provider playback. The previous managed-
browser YouTube experiments are historical and do not certify this route.
P3's ordinary live-QUIC fixture proves a two-runtime content authority and
chat without any browser launch; actual two-device synchronization,
advertisements, fullscreen/focus, hardware call capture, OS gestures and
release-version behavior remain owner acceptance. The hosted visual
Discovery fixture was adapted to assert no implicit opening, external-only
labels, manual room handoff and exact pasted YouTube ID; the ten real
Chromium media-matrix scenarios are unchanged and not run on this Mac.

## Local gates and Git

- Mac Apple Silicon, actual T7 checkout, Rust 1.98.0 pinned and offline.
  `cargo fmt --all --check`, strict all-target/all-feature workspace Clippy,
  and exact serialized locked workspace suite passed: **1,573 passed, 0
  failed, 16 ignored** across 27 suite summaries. The three P3 cases above
  passed; this run also exercised real libmpv, loopback and varied source
  transitions. No browser or account was invoked by the P3 fixture.
- pnpm 11.10.0 frozen offline install, strict ESLint, **865/865** Vitest,
  TypeScript and production build passed. Exact unchanged CI aggregate budget
  passed: JS **762,897 / 778,240 B** (15,237 B smaller than P2), CSS
  **157,445 / 163,840 B**, and largest asset **40,404 / 131,072 B**. No
  Safari target, build budget, dependency lock, Tauri capability, CSP or
  media timing threshold was weakened.
- The final user interface was type/build checked. The modified Discovery
  visual script parses, but its isolated hosted Chromium run and the
  retained ten-scenario real media matrix were not run here. Fixture results
  are not billing, platform, Windows, installed-app or Safari sign-off.
- Start point: local `main` at `0461a77`. This report belongs to the
  local P3 commit whose exact SHA/tree are recorded in the indexed Downloads
  transcript. Tracking ref unchanged; no remote writes or hosted CI. The
  pre-existing untracked path was left alone. No build/install package, no
  provider account or credentials, and no work under the next prompt.
