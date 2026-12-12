# Real-provider verification checklist

Provider Sync for Netflix, Prime Video, JioHotstar and YouTube is implemented and
automated-tested, but automated tests drive localhost pages and synthetic tab
fixtures. **Nothing in this file has been proven until the rows below are filled
on real provider pages with real, authorized accounts.** Movie Party never stores
or automates provider credentials: you sign in yourself inside managed Chrome.

Run one provider at a time. Record the observation, not the intention.

## Before you start

1. Google Chrome installed and not already running with the Movie Party profile.
2. Tailscale signed in on both devices, same tailnet.
3. `cargo test -- --test-threads=1 --ignored` with
   `MOVIE_PARTY_ALLOW_VISIBLE_CHROME=1` set — these tests open real, visible
   Chrome windows by design ([providers/chrome/mod.rs](../src-tauri/src/providers/chrome/mod.rs)
   `require_visible_chrome_consent`). Never run them beside an unattended
   Movie Party session.
4. A second device signed in with a **different** account than the host's, where
   possible. Requirement: the two people must not be assumed to share an account,
   catalogue, entitlement or region.

## Evidence tiers

Use exactly these three values. `PARTIAL` never means "verified".

| Tier | Meaning |
|---|---|
| `LIVE-VERIFIED` | Observed on the real provider page on a named OS and date. |
| `AUTOMATED-ONLY` | A test exercises the code path against a fixture or localhost page. |
| `UNVERIFIED` | Implemented, but nothing has ever observed it on the real site. |

## Per-provider routes

These are the only URL shapes `parse_content` accepts. Anything else must be
rejected with a message naming the recovery.

| Provider | Accepted routes | Episode discriminator | Canonical form |
|---|---|---|---|
| Netflix | `/watch/{digits}`, `/title/{digits}`, `/title/{digits}/watch` | `?ep=` or `?v=` | `https://www.netflix.com/watch/{id}[?ep={e}]` |
| Prime Video | `/detail/{id}`, `/detail/{a}/{id}`, `/gp/video/detail/{id}` (amazon.com requires the `gp` route) | `?eid=` | `https://{host}{path}[?eid={e}]` |
| JioHotstar | any path containing `movies`/`shows`/`tv`/`watch` and an 8–20 digit segment | the digit segment is already episode-level | `https://{host}/{path}` |
| YouTube | `/watch?v=`, `youtu.be/{id}`, `/shorts/`, `/embed/`, `/live/` | 11-character video ID | `https://www.youtube.com/watch?v={id}[&list={p}]` |

## Checklist rows

Fill `Result` with `PASS`, `FAIL`, `BLOCKED` or `NOT AVAILABLE`, plus one line of
what you actually saw. A blank row is an honest answer; a guessed one is not.

### 1. Every subscription provider (Netflix, Prime Video, JioHotstar)

| # | Check | Expected | Result |
|---|---|---|---|
| S1 | `provider_search_url` opens the provider's own search page | Real results page; Movie Party shows no invented catalogue | **BLOCKED** — no signed-in Netflix/Prime Video/JioHotstar account on this machine; needs the user's own authorized session |
| S2 | Login gate detected on a signed-out profile | `LoginRequired`, prompt to sign in in Chrome, never a blank player | **BLOCKED** — no signed-in Netflix/Prime Video/JioHotstar account on this machine; needs the user's own authorized session |
| S3 | After you sign in yourself, the tab becomes selectable | Title and content identity extracted from the provider page | **BLOCKED** — no signed-in Netflix/Prime Video/JioHotstar account on this machine; needs the user's own authorized session |
| S4 | `media_identity` returns the real title, not the site name | No `Netflix`/`Prime Video`/`Hotstar` placeholder titles | **BLOCKED** — no signed-in Netflix/Prime Video/JioHotstar account on this machine; needs the user's own authorized session |
| S5 | Does the page expose `data-video-id` / `data-content-id`? | Record the literal value — this decides whether `player_content_id` can ever match `content_id` ([selection.rs:49](../src-tauri/src/providers/selection.rs#L49)) | **BLOCKED** — no signed-in Netflix/Prime Video/JioHotstar account on this machine; needs the user's own authorized session |
| S6 | Show a **movie** end to end | Play, pause, seek apply and are observed back | **BLOCKED** — no signed-in Netflix/Prime Video/JioHotstar account on this machine; needs the user's own authorized session |
| S7 | Show an **episode** of a series | Host and guest land on the same instalment, not the show page | **BLOCKED** — no signed-in Netflix/Prime Video/JioHotstar account on this machine; needs the user's own authorized session |
| S8 | DRM: is a real `<video>` element present while protected playback runs? | If no visible `<video>` exists, generic HTML5 control **cannot** work — record it as a structural limit, not a bug to hide | **BLOCKED** — no signed-in Netflix/Prime Video/JioHotstar account on this machine; needs the user's own authorized session |
| S9 | Programmatic `play()` / `pause()` / `currentTime` on the protected element | The provider's own player obeys; if it refuses, say so | **BLOCKED** — no signed-in Netflix/Prime Video/JioHotstar account on this machine; needs the user's own authorized session |
| S10 | Multi-device: both peers report matching evidence before consensus | Ready never reached on one peer alone | **BLOCKED** — no signed-in Netflix/Prime Video/JioHotstar account on this machine; needs the user's own authorized session |
| S11 | Title unavailable on the guest's account or region | Guest sees a meaningful error naming the recovery (choose another title / retry), host is not silently blocked | **BLOCKED** — no signed-in Netflix/Prime Video/JioHotstar account on this machine; needs the user's own authorized session |
| S12 | Guest closes the tab mid-party | Selection invalidated with a prompt, never a false `PlaybackReady` | **BLOCKED** — no signed-in Netflix/Prime Video/JioHotstar account on this machine; needs the user's own authorized session |
| S13 | Guest's session expires mid-party | `AuthRequired`, sign-in guidance, no black-frame claim of playback | **BLOCKED** — no signed-in Netflix/Prime Video/JioHotstar account on this machine; needs the user's own authorized session |
| S14 | Site redesign breaks a selector | Detected as an issue on the tab, not a silent "no tabs" | **BLOCKED** — no signed-in Netflix/Prime Video/JioHotstar account on this machine; needs the user's own authorized session |
| S15 | Managed Chrome relaunched with the persistent profile | Still signed in; ownership lease recovers | **BLOCKED** — no signed-in Netflix/Prime Video/JioHotstar account on this machine; needs the user's own authorized session |
| S16 | Window closed from the taskbar, not in-app | Process tree reaped, app reports recovery instead of a stuck state | **BLOCKED** — no signed-in Netflix/Prime Video/JioHotstar account on this machine; needs the user's own authorized session |
| S17 | **Content replacement mid-party** (M5B): let the provider auto-play the next episode, or navigate the tab to another title | Room stops with `MP-PROVIDER-008` ("Content changed in the provider…"), never drift-corrects two different titles; recovery is to return both tabs to the agreed title and retry | **BLOCKED** — needs a real signed-in session; unit-tested only (`content_replacement_is_detected_by_id_or_title`) |
| S18 | **Manual sync (limited) mode** (M5B): host clicks "Switch to manual sync", then plays/pauses/seeks in each player by hand | Banner "Manual sync (limited)" shows on both devices; Movie Party sends no play/pause/seek commands; "Resume automatic sync" restores control | **BLOCKED** — needs a real signed-in session; unit-tested only (`manual_sync_never_commands_the_provider_player`, `guest_learns_the_hosts_manual_sync_mode_from_the_room_event`) |
| S19 | **Title not available to this account/region** (M5B): the guest's own authorized session cannot play the agreed title | `AccessRestricted` readiness with the honest copy from `access_restriction_message`; Ready is refused with `MP-PROVIDER-009`; no sign-in prompt, no drift correction | **BLOCKED** — needs a real signed-in session; unit-tested only (`access_restriction_is_its_own_readiness_state`, `every_provider_has_an_access_probe`) |
| S20 | **Own authorized session per participant** (M5B): both devices are signed in to different accounts | Each device plays from its own app-owned Chrome profile; no cookie, token, session or account crosses the wire | **AUTOMATED-ONLY** — structurally enforced (`ProviderSelection` carries no secrets, `deny_unknown_fields`) and pinned by the profile tests; live two-account run still blocked |

### 2. YouTube Provider Sync (managed Chrome path)

Same rows as above, plus:

| # | Check | Expected | Result |
|---|---|---|---|
| Y1 | `real_youtube_provider_sync_uses_chrome_cdp` | Already `LIVE-VERIFIED` on macOS: player detected, real `currentTime`, pause true, seek moved the playhead. Re-record on Windows | **PASS (macOS, 2026-10-26)** — re-ran with `MOVIE_PARTY_ALLOW_VISIBLE_CHROME=1`: player detected on a fresh managed profile, pause accepted, seek moved the playhead to 1.0 s. The first run of the day failed with "no HTML5 player was detected"; the wait was a single fixed 8 s sleep, so the verdict depended on YouTube's mount time — the assertion is unchanged, the wait is now a 30 s poll |
| Y2 | Embedding-restricted video | Falls back to managed Chrome, never a blank in-app frame | |

### 3. YouTube in-app IFrame player

| # | Check | Expected | Result |
|---|---|---|---|
| P1 | Cinema view shows the official player, unobstructed | No Movie Party overlay inside the player rectangle | |
| P2 | Autoplay blocked until you press play once | `GESTURE_REQUIRED`, actionable copy | |
| P3 | Errors 2, 5, 100, 101, 150, 153 | Each maps to its own recovery message | |
| P4 | Handoff in-app ↔ managed Chrome | Only one audible player at a time | |
| P5 | Two devices, both in-app driver | Positions agree; disagreement pauses instead of drifting | |
| P6 | WebView2 (Windows) differences vs WKWebView | Requirement 16 — currently unmet | |

## Run log

| Date | What ran | Result |
|---|---|---|
| 2026-10-26 | `real_youtube_provider_sync_uses_chrome_cdp` (visible Chrome, managed profile) | PASS — see Y1. An adaptive player wait replaced the fixed 8 s sleep after a false failure. |
| 2026-10-26 | `MOVIE_PARTY_ALLOW_VISIBLE_CHROME=1 cargo test --lib providers::chrome -- --include-ignored` | 39 passed / 1 failed on the first attempt (the fixed-sleep false negative above), 40/40 on re-run. Covers real CDP launch, tab following, profile persistence, and launch-timeout tree reaping. |
| 2026-10-26 | Netflix / Prime Video / JioHotstar rows | Not run — no authorized provider session exists on this machine. Every S row is blocked, not passed. |
| 2026-12-10 | M5B rows S17–S18 (content replacement, manual sync mode) | Not run — still no authorized provider session. Both behaviours are unit-tested only; they are recorded as `AUTOMATED-ONLY`, never as live evidence. |
| 2026-12-10 | M5B rows S19–S20 (access restriction, per-participant sessions) | Not run — still no authorized provider session. `cargo test --lib -- providers::` passed 122/0; recorded as `AUTOMATED-ONLY`. |
| 2026-12-12 | M18B review of S17–S20, Y1–Y3, P1–P6 (no live run; code and automated halves only) | Not run live. No provider account was signed in to, no installed browser was launched on this Mac, and no second device exists. `cargo test --lib` 1266 passed / 0 failed / 15 ignored keeps the automated halves green; every live row stays BLOCKED with its reason. Return-to-automatic sync is now recorded as verified at the flag and policy level only (`MP-097`, `docs/M18B_REPORT.md` §5). |
| 2026-10-26 | In-app IFrame player (P1–P4) | Not re-run today; see `YOUTUBE_PLAYER_BATCH5_REPORT.md` for the automated coverage and the live runs recorded there. P5 still needs two devices; P6 still needs Windows. |

## What must never be recorded as a pass

- Provider Shared / screen capture: **disabled by design**. `shared_available` is
  `false` for every provider with the reason
  "Provider Shared is experimental and unavailable until capture is verified on
  this device." If capture is tested, that is a separate experiment with its own
  document.
- Any DRM-key extraction, ad skipping, or login automation — out of scope by
  product rule and by provider terms.
- Any capture or retransmission of protected provider video. Each participant
  always plays from their own authorized session; Movie Party only aligns the
  playheads.
- A `PlaybackReady` derived from Chrome launching, a tab existing, or a page
  finishing loading. Ready requires a real media observation.
- Treating "the fixture rendered" as "the provider worked".

## Report

Write the outcome to `PROVIDER_BATCH6_REPORT.md` in the three-tier vocabulary,
splitting supported / partially supported / unverified operations. Do not promote
a capability declaration until the row that justifies it is filled.
