# M25B — Browser Matrix, Safari and Authorized Provider Compatibility

Batch date: 2026-12-14, revision `f137d0c` (base) + the two M25B changes named
below. No browser, packaged GUI application or Keychain access happened on this
Mac; the owner rule was followed for every check in this batch.

## 1. Generic browser matrix (M18A ten-scenario gate) — audit result

Files: `src-tauri/src/providers/generic_browser_matrix.rs`,
`.github/workflows/ci.yml` ("Generic website browser matrix" step).

The gate is real and correctly wired:

- **Selection.** The step filters `generic_browser_matrix` and fails the job
  unless exactly ten scenarios match. Re-verified here (no browser launched):
  `cargo test --lib generic_browser_matrix -- --list` → **10** matching tests,
  `scenario_01` … `scenario_10`, one per required case.
- **Failure on missing execution.** The step then runs the filter for real and
  greps the summary for `test result: ok. 10 passed; 0 failed`; a zero-test run
  or a partial pass fails the job.
- **Deadline.** NEW in M25B: the step now sets `timeout-minutes: 20` (the job
  had none, so GitHub's 360-minute default applied — an apparent hang would
  have burned runner minutes for six hours before failing).
- **Synthetic media.** Every scenario drives a throwaway loopback server
  (`spawn_server` binds `127.0.0.1:0`) serving generated HTML and short
  synthetic MP4s; nothing external is fetched and no credential exists.
- **Scenario → required case map (one-to-one, confirmed by reading each body):**
  single HTML video · multiple media elements · advertisement-like temporary
  media · dynamic player replacement · direct MP4 · HLS (asserts this Chromium
  answers no HLS and the report must not claim `NativeHls`) · embedded player
  with normal permission boundaries · live/unseekable · navigation and reload ·
  unsupported player refusal.
- **Real playback, not string checks.** Each scenario launches a real headless
  Chrome over CDP and asserts observed playback state (documents, candidates,
  play/pause/seek, readiness), not source text.

### Matrix execution status — BLOCKED on this Mac and in this chat

The ten cases have still never executed. This Mac forbids launching Chrome
(keychain rule; recorded in the register since M18A). The one authorized runner
would be this repository's own CI (`gh workflow run ci.yml` on the macOS runner,
which ships Chrome), but this chat has **no `GITHUB_TOKEN` / GitHub
credentials**, so dispatch was refused — not attempted and failed: the
credential is simply absent. If the owner runs it once from the Actions tab,
the step prints the per-scenario summary; acceptance stays "matrix executed in
CI" as the outstanding item (MP-084, still OPEN as environment-blocked).

## 2. Generic source safety — audit result

File: `src-tauri/src/providers/generic_source.rs`. The full negotiation surface
runs host-free, so this batch executed it for real:

`cargo test --lib providers::generic_source` →
**34 passed; 0 failed; 0 ignored** (exit 0).

Required scenario → existing test, each read and confirmed to assert behaviour
(not strings): redirects/credential and opaque-segment leakage are covered by
`a_descriptor_never_carries_the_query_string_credentials_or_media_url`,
`a_url_with_inline_credentials_is_refused_outright`,
`a_signed_url_is_never_shareable`, `a_session_slug_path_is_never_shareable`;
private and loopback destinations by
`a_page_on_this_machine_or_the_lan_is_never_shareable`; unexpected navigation
by `navigation_sends_the_guest_back_to_the_offer_even_for_the_same_picture` and
`a_peer_cannot_inject_a_shareable_address`; changed media identity and stale
approval by `a_new_generation_invalidates_the_previous_approval`,
`approving_a_page_from_an_older_generation_is_refused`,
`a_command_for_an_older_generation_is_refused`,
`a_different_page_on_the_same_site_is_a_mismatch`,
`a_known_different_movie_cannot_be_confirmed_into_readiness`; readiness gating
by `confirming_a_metadata_match_lands_in_limited_not_ready` and
`the_guest_never_opens_the_page_without_its_own_approval`.

**No tokens, cookies, signed URLs or authorization headers are transmitted:**
the descriptor is versioned data with origin + 16-hex path digest only
(`a_descriptor_never_carries…` asserts the serde wire form); signed query
strings never reach probe or descriptor
(`a_signed_query_string_never_reaches_the_probe_or_the_descriptor`). No defect
found; nothing changed.

## 3. Safari — audit result

Files: `safari/SafariWebExtensionHandler.swift`, `safari/MoviePartyApp.swift`,
`safari/MovieParty.entitlements`, `scripts/make-safari-extension.sh`,
`docs/COMPANION_SETUP.md` (§ "Safari on macOS").

- **Bridge ↔ extension compatibility.** The handler speaks the same wire format
  the Chrome host uses — 4-byte little-endian length prefix, then JSON, with
  the same 1 MiB maximum (`guard length > 0, length <= maximum`) — and the
  loopback listener verifies signatures exactly as for Chrome, so the
  extension's signed frames need no Safari-specific path. Port discovery comes
  from the endpoint document published while the companion runs.
- **Packaging.** `scripts/make-safari-extension.sh --dry-run` →
  `dry run — inputs ok`, listing the converter / replace / xcodebuild sequence.
  MP-095's fix (replace the generated `@main` in place, pass
  `CODE_SIGN_ENTITLEMENTS`) is present; entitlements stay least-privilege
  (no `com.apple.security.network.server`, etc.).
- **Small doc fix (M25B):** the script header said bundle `com.movieparty.safari`;
  the script actually configures `app.movieparty.safari`. Corrected.
- **Owner procedure** already exists and matches the script:
  `docs/COMPANION_SETUP.md` § Safari on macOS — Xcode prerequisites check,
  `scripts/make-safari-extension.sh` with **Sign to Run Locally**, Safari →
  Settings → Developer → Allow unsigned extensions (reset every Safari quit),
  per-site extension permission (not blanket), then pair in Movie Party →
  Settings → Providers → Companion.
- **A typecheck is not a load test — stated plainly:** Swift sources type-check
  (M18B, MP-094) and the packaging logic was exercised against a stubbed
  converter, but no Safari build, load, permission prompt or pairing has ever
  happened. This machine has no Xcode. **Safari load: BLOCKED (owner, Xcode
  required)** — same status the compatibility matrix already records
  (`PARTIALLY IMPLEMENTED … never built, loaded or paired`). Do not advertise
  Safari control until PV-H records a real build and load.

## 4. HLS decisions — MP-085 / MP-086 reconciled

- **MP-085 (Chromium HLS).** Evaluated in M25B; **decision: do not bundle an
  HLS player library now.** The app-controlled Chromium path has no HLS demand
  that manual sync does not already meet honestly, and adding `hls.js` would
  cost: Apache-2.0 licence (compatible, but a new third-party surface),
  ~0.5 MB minified (~130 kB gzip) added to the extension payload, in-page MSE
  re-muxing of every segment (guest CPU/battery), CORS-readable-HLS-only
  benefit, and a wider page-access surface. It would **never** be injected into
  third-party subscription sites. Full reasoning recorded in
  `docs/tracking/ISSUE_REGISTER.md` MP-085. No dependency was installed;
  nothing needs approval because nothing was added. HLS on Chromium is
  described accurately everywhere as NOT SUPPORTED, staying on manual sync.
- **MP-086 (Safari native HLS).** Still modelled only
  (`WebsiteSupport::NativeHls`); no Safari build exists, so it stays unverified
  and unadvertised, pending the owner build in §3. Matrix scenario 08 pins the
  Chromium behaviour: if that browser ever answered HLS natively the scenario
  must assert `NativeHls`, never the refusal.

## 5. Provider acceptance — owner-operated checks

No provider session, DRM circumvention or browser launch happened here. The
owner-facing checklist is `docs/PROVIDER_VERIFICATION_CHECKLIST.md` (Netflix,
Prime Video, JioHotstar, YouTube; player detection, pause, seek, buffering,
command settlement, manual mode, return to automatic sync), plus the physical
validation matrix. YouTube already has LIVE-VERIFIED evidence (Y1,
`real_youtube_provider_sync_uses_chrome_cdp`); the remaining providers stay
owner-operated because each requires the owner's logged-in session in a real
browser on this Mac — forbidden here. **Provider acceptance beyond YouTube:
BLOCKED (owner-operated, needs logged-in sessions in a real browser).** DRM,
advertisements and provider restrictions are never bypassed by design;
observation is read-only from the page.

## 6. Changes made in this batch

1. `.github/workflows/ci.yml` — the browser-matrix step gets
   `timeout-minutes: 20` (deadline requirement; the job had none).
2. `scripts/make-safari-extension.sh` — header bundle id corrected to
   `app.movieparty.safari` (the value the script actually sets).
3. `docs/tracking/ISSUE_REGISTER.md` — MP-085 records the M25B evaluation and
   what approval would have to weigh; MP-084 stays OPEN (environment).
4. `docs/tracking/COMPATIBILITY_MATRIX.md` — HLS-on-Chromium row points at the
   MP-085 evaluation.
5. This report.

## 7. Completion status

- Runnable isolated checks executed with real results: matrix selection count
  (10), generic-source safety suite (34 passed / 0 failed), packaging dry-run
  (inputs ok).
- Confirmed defects fixed: none found beyond the two small doc/gate items
  above; source safety, the matrix wiring and the Safari bridge all held.
- **BLOCKED (recorded, not silently dropped):** executing the ten real-browser
  cases (no GitHub credentials to dispatch CI; no Chrome launches on this Mac);
  Safari build/load/pairing (owner, Xcode); provider acceptance beyond YouTube
  (owner, logged-in sessions); the matrix on a physical second device.
