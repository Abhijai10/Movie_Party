# M35A — Final product engineering acceptance

**Verdict: scoped local engineering evidence only. No public, physical, or
hosted release signoff.** The subject is local main frozen at
`460043fd7b2f35b1536b637eb2342cfec849480a` plus the explicitly listed M35A
companion/status, local selection and provider copy corrections and independent acceptance fixtures. Both tested
runtime and application source identities, result logs and publication status
are recorded below. The native/workflow source is unchanged from that SHA;
its Git listing fingerprint for Rust/companion and locked inputs is
`e52b45f273c4e31351e51b33179e480b3d84a87a`. All fixtures used isolated SSD storage and controlled
loopback/synthetic data. No app installer, operating-system browser, owner
profile, device capture, provider account, signed artifacts or credentials
were accessed. Only normal and defensive correctness checks were in scope.

## Independent trace

Reviewed M31A and follow-up, M31B, M32A and optional browser amendment, M32B
and amended discovery, M33A, M33B and amended communication, and M34A
including its measured follow-up. Also compared A1/A2 and P1/P2/P3 boundary
decisions with the current app/runtime. Reports are historical evidence, not
acceptance on newer code. Verified recognized entry points in
`resolveAppScreen`, `AppShell`, `useAppSnapshot`, `useRoomChat`,
`useNativeInvites`, `RoomPlayback`, `useRoomCall` and current Rust
registration/companion/temp media, rather than treating a button, route or
newer report as proof of it working.

### Owner observations and dispositions

“Fixed locally” means the designated surface was exercised or a relevant
existing runtime contract was independently run. A fixture represents its
declared input only. “Blocked” below is neither a defect dismissal nor a pass.

| Owner observation | Disposition and independent evidence |
|---|---|
| Dark/light across screens | Verified locally in 76 dark/light mounted cases (19 scenes × two widths × two palettes), a real persisted Settings toggle, reduced motion and the unchanged black movie backing. No claim about system chrome, all dimensions, mobile hardware or exact hosted Chromium matrix. |
| Tailscale crowded in short windows | Verified locally in both palettes: both short-window actions stay in view at 900×600 with at least a 44 px target. Existing Rust readiness/integration probes exercised real app logic; owner admin/installed service, cold approval and private peer reachability unverified. |
| Guided Setup vs normal friendship | Fixed in local route/identity contracts: Guide is distinct from ordinary Friends invite; Partner Connect error route depends on the exact reachability failure. `appRouting.test`, `onboardingUiContracts`, and native onboarding/trusted-friend gates. No real access profiles or external invite delivered. |
| File selection spacing/buttons | Reproduced and fixed: the old picker lingered alongside the confirmation. Actual WebKit verifies one visible filename, no old action, full accessible name, Change without re-picking, and confirmed local-create fixture callback. Native local-file/range/real-player integration separate; no system file dialog launched. |
| Duplicate chat/history cap | Fixed locally: independent new/replayed/equal sequence handling plus matched message/ACK, stale room, ordered history, bubble retirement and real two-seat transport cases. Production snapshot cap also checked in `a2_runtime_profile`; recent window and future rate of events are distinct. |
| Simplified provider/source selection | Verified locally with mounted synthetic catalogue: failed lookup, separate titles, regional offers, explicit external-only click/manual room and independently entered public video check. Native P1/P3/selection acknowledgement tests distinguish source identity and ready from link selection. Real services/entitlements blocked. |
| Full-width Discover background | Verified locally: rendered Discover canvas fills both tested widths in both palettes. Content max-width intentionally remains separate from the full shell palette. |
| Compact consistent Settings controls | Verified locally: nine real navigation sections and typed Diagnostics fixture, no unhandled page errors. Retained same appearance control and labelled sections, not an all-window installed keyboard/compositor claim. |
| Preferred browser/profile | Verified in rendered Settings: preferred browser, reminder-only label, truthful status states and retired stale response after unlink. Preference and local reminder do not open a browser, list profiles or change player. Real profiles and installed browser choice blocked. |
| Provider setup / truthful readiness | In M35A, observed contradictory desktop copy when paired but disconnected. The persisted pairing is shown independently of current tab activity; failed status says it is retrying and a previous poll cannot undo an acknowledged unlink. Safari setup now names the real Settings section. Verified in rendered Settings: preferred browser, reminder-only label, truthful status states and retired stale response after unlink. Native ordinary status/reconnect fixtures remain unchanged. |
| Pair existing browser extension | Verified only in protocol, mocked extension tests, private native companion transport and host binary. Real install, browser profile, popup pairing, native host actual registration, trusted permissions and signed Safari are blocked on physical/hosted acceptance. |
| Visible Ghost/Privacy | Verified from rendered buttons under synthetic IPC: Ghost hides chat but not playback; Privacy suspends capture and does not restore the mic on exit. Native exact room/capture-revision ordinary cases retire tracks and require explicit re-enable; no physical mic/camera/permission or PiP call tile signoff. |
| Cold/warm invitations | Fixed locally for queue and real two-runtime handoff path: native readiness/self/expiry, replay/order, decline and ordinary cold invite test, retained active room until accepted. Finder/OS URL launch and devices blocked. |
| Phone remote discoverability/pairing | Verified browser section discoverability and bundled 390 px phone UI, touch size, theme and accepted Pause under a synthetic API. Native private server tests cover device/pairing scope, expiry, grants/revoke and duplicate request receipt. No physical phone, QR camera, browser account, actual private tailnet pairing. |

### Application regression scope

| Area | Exact current evidence |
|---|---|
| Identity/invites/readiness/room authority | Serial Rust `host_guest_wiring`, `m2_integration`, `two_person_acceptance`, readiness/routing TypeScript, and current mounted flow where named. Fresh isolated DBs, explicit own/other identities, real loopback/authorized duplicate rejection, no actual invitation to any third party. |
| Real local media, independent tracks, transfer | Staged libmpv native surface, audio, subtitles, range server and software render; `m3_integration`, `m3_closure`, `real_episode_end_to_end` and `two_person_acceptance`. Confirmed genuine PCM/decoder/transport tests were not silently skipped. Windows-only binary gate is not a Mac run. |
| Consensus/drift/reconnect/replacement | Serial native control/rendition/reconnect suites, M33A generation workers and existing `rendition_real_player`. No two-device WAN, OS sleep or installed PiP acceptance. |
| Chat/group/call/Ghost/Privacy | Existing native QUIC/room/capture, React chat and mock mesh/device tests and the focused visible-mode fixture. No real device acquisition. |
| Schedule/preload/social/phone | Native persistent schedule and real cancel/preload task cleanup, ordinary social ACL/visibility, phone exact request ordering and deduplication; TypeScript social/catalogue history and shipped phone fixture. |
| Providers, browser destination/document and Continue Watching | Static authorized-entry/origin and actual adapted ordinary state tests; P1 genuine range, compiled P2 policy/unsupported states, P3 exact public selection/ACK and source-type history. No arbitrary website as playable, no live subscription identity or remote protected frame. |
| Version/packaging integrity | Exact reusable parity gate and unit tests for artifact manifest/verification and acknowledgement. Synthetic sign/verify fixtures only; actual RC/installer and GitHub signed-asset jobs not run. |

## Exact local gates

- Node 26.7.0/pnpm 11.10.0: frozen offline lock validation with no dependency
  lifecycle scripts; strict ESLint, **888/888 Vitest** across 82 files,
  TypeScript, production Vite build, existing asset caps, visual script
  syntax and the generated inventory passed. Extension and release
  integrity separately reran **67/67 across nine files**, already included
  in the full frontend count. Dependencies and locks are unchanged.
- Managed headless WebKit 27.2: **76 theme/layout cases, six focused
  journeys** with zero unhandled page errors. Synthetic metadata and
  ordinary loopback IPC/JavaScript fixtures, not provider or real device
  sessions. The stale unlink and duplicate file picker assertions failed
  before the changes and passed afterward; a malformed fixture-only
  Diagnostics mock was corrected without ignoring its errors.
- Rust 1.98.0 locked offline serial workspace reported **1,586 passing,
  no failed, 17 ignored across 28 result groups** (1,452 in the principal
  lib harness). This included actual CALayer, audio, subtitles, range,
  EOF, independent track state on two real players, software renderer and
  encode, plus hosted-independent Companion entry point. Three existing
  conditional host-CLI compatibility probes reported pass but do not prove
  active Tailscale coverage here; they are not credited as isolated
  physical tests. Their machine-specific output was not read or copied.
- Rustfmt and locked offline all-target/all-feature workspace Clippy
  (denied warnings) passed. Both Swift sources typechecked; entitlements
  passed syntax checks. No conversion, signing or Safari launch. Exact CI
  version parity script: all four declarations agree at **0.9.10**.
- Locked advisories: npm public registry returned zero findings. Public
  RustSec database `0be4086`, dated 2026-12-20 (1,666 advisories), returned
  zero vulnerable locked entries, with four unmaintained and six yanked
  package-entry warnings retained. No dependencies upgraded, findings
  suppressed, or maintenance claim from a zero vulnerability count.
- Gitleaks 8.30.1, fully redacted tracked work only: nine `generic-api-key`
  matches, six ordinary Rust test values, two companion test-vector fields
  and one storage cache key. Reviewed as false positives in context. Raw
  scanner code 23 (matched patterns) was retained; no literal values or
  unrelated untracked file were accessed or copied.

### Explicit non-runs and platform conditions

- The existing GitHub macOS **Generic website browser matrix (10
  scenarios)**, `src-tauri/src/providers/generic_browser_matrix.rs`, and
  hosted workflows have not changed. The separate M31B visual runner keeps
  every case and preserves its assertions: selectors match the actual
  “Connected Services” and “Open service home page” labels and the clearer
  explicit browser-only copy. A typed mock for Diagnostics replaces an
  obsolete mock missing the native metadata fields, rather than ignoring
  the resulting page errors. Exactly ten
  original generic scenarios were enumerated from the same current native
  binary. Executed locally: **0/10**, by owner constraint; the managed
  WebKit UI tests are neither a replacement nor Safari certification.
- Rust's normal selected suites left **17 ignored**, detailed below.
  An ignored test stays unexecuted for this batch. The cfg-gated
  Windows-only surface test binary ran zero cases on macOS.
- No hosted workflow dispatch or publication. `ci.yml` is manually
  dispatched, not a push-event gate. Required future hosted coverage:
  version, frontend/build/visual Chromium/budget, macOS and Windows Rust,
  named runtime availability/exclusions, ten original Chromium cases,
  adjacent advisory jobs, platform/signed release acceptance as applicable.
  The standalone `release-gates.yml` is invoked by both RC and release;
  it runs frontend and a narrower **macOS lib** suite with three named
  libmpv-dependent cases skipped there. Actual release separately runs
  real macOS packaged range/controls/rendition/encode validations with the
  runtime it constructs. Nothing here asserts those hosted runs occurred.
- Source review: RC is manual and uploads test artifacts only; there are
  exact version and platform gates. Public release is tag or deliberate
  dispatch, checks the common version and gates before platform packaging,
  then independently verifies artifacts, creates and checks the signed
  manifest. Neither packaging, credentials, app/UI signing entitlements nor
  installer contents were exercised on actual RC assets in #19, as required.
- TMDB: historical private two-person RC docs intentionally describe a
  bundled public-and-rotatable read credential when a release environment
  supplies it. Strictly public release remains blocked on that policy and
  actual package checks if the chosen credential must not be exposed. No
  value/owner configuration was checked. User can still provide a device
  key; an absent key must not prevent ordinary local media workflows.
- Remaining QA: installed layouts/focus/cold handoff, OS/physical
  Tailscale pairing, real Windows, native/webview GPU long-session memory,
  two physical devices, genuine mic/camera/call and actual remote
  permissions, installed companion/Safari and explicitly authorized
  provider capability. None are inferred from a green serial fixture run.

<details><summary>All 17 ignored native tests (not passes)</summary>

- `app_runtime::m34a_metrics::m34a_snapshot_construction_and_serialization_probe`
- `app_runtime::youtube::tests::real_managed_chrome_fallback_hands_back_to_single_iframe_driver`
- `providers::chrome::tests::real_chrome_follows_active_tabs_and_detects_closed_targets`
- `providers::chrome::tests::real_chrome_launches_and_evaluates_cdp`
- `providers::chrome::tests::real_chrome_profile_storage_survives_managed_close_and_relaunch`
- `providers::chrome::tests::real_youtube_provider_sync_uses_chrome_cdp`
- `providers::generic_browser_matrix::scenario_01_real_html_video_plays_pauses_and_seeks`
- `providers::generic_browser_matrix::scenario_02_multiple_elements_need_an_explicit_choice`
- `providers::generic_browser_matrix::scenario_03_replacement_media_invalidates_the_old_token`
- `providers::generic_browser_matrix::scenario_04_cross_origin_frames_are_not_reached_into`
- `providers::generic_browser_matrix::scenario_05_a_direct_media_url_is_a_player_of_its_own`
- `providers::generic_browser_matrix::scenario_06_hls_is_reported_by_what_this_browser_can_play`
- `providers::generic_browser_matrix::scenario_07_an_advert_swap_is_a_new_generation_not_a_seek`
- `providers::generic_browser_matrix::scenario_08_live_like_content_is_unseekable_and_honest`
- `providers::generic_browser_matrix::scenario_09_navigation_leaves_the_old_page_commandless`
- `providers::generic_browser_matrix::scenario_10_unsupported_players_are_reported_not_guessed`
- `sustained_playback_is_bounded`

</details>

## Performance and hardening scope

Prior M34A exact candidate strict native evidence was 516 ms startup,
30/30 FPS, no steady/decoder drop and 4.36× encode; old #17 cold miss was
visible, later baseline 495 ms. Its counterbalanced managed WebKit series
showed no speed gain (38→45 ms first contentful paint, 60→61.5 ms Home
DOM, 3→4 boot root commits). This batch changed small Settings status
/selection controls and instructions plus tests/docs: no player, transfer, room,
snapshot, encoding, static asset target or execution limit changed. See
final strict fixture status below; no broad native/memory claim from copy
fixes. Existing 90% delivered FPS, 1× encode, 3 s startup, and asset
budgets are not altered.

Separate strict timing was not repeated because audited native media and
timing paths are byte-identical to the earlier measured tree. The current
ordinary workspace reran actual staged-libmpv native surface, range,
independent track/decoder and AVFoundation encode checks. The measured
bundle is **759.0/153.9/39.5 KiB** (JS/CSS/largest), still within the fixed
760/160/128 KiB caps. No new startup or memory improvement is claimed.

## Separate verdicts

| Target | Verdict and reason |
|---|---|
| macOS | Local engineering GO for the verified native/synthetic core and managed frontend scope. Installed Mac package/startup, permissions and genuine UI/call/peer acceptance remain pending. |
| Windows | Not certified; cfg-gated native/window test did not execute on macOS, hosted Windows and physical runner/device required. |
| Two-person local playback | Local engineering GO for real loopback host/guest transfer/range, independent tracks, failure/reconnect/ownership and staged decoding. Two installed users across real network not verified. |
| Existing browser and Safari | Local contract/fixture only. Existing-host protocol is proven independently; Chromium matrix and actual install/pairing still open; Safari Swift typecheck is compilation only, not converted/signed/installed acceptance or playback. |
| Provider playback | Only permitted source paths with existing proven capabilities. Official licensed account and remote actual provider not verified, browser-only remains explicit manual; arbitrary protected content unsupported. |
| Phone remote | Native HTTP and shipped UI fixture GO, physical discoverability/QR/pairing/permissions all pending. |
| Expanded features | Local engineering gate only for declared room, social and performance behavior; unavailable/window/device interactions remain explicit. |
| Public release | **NO-GO**: no exact hosted results, no actual signed packages or platform/device release acceptance. Leave later prompts and hosted/publication to the owner's planned sequence. |

No next prompt or install/package build was started in this checkpoint.

## Hosted CI follow-up — run #59

The owner later pushed original M35A SHA
`a4f389f9003afab05c5cf439e0feb697535b2555`. The normal non-publishing
GitHub [CI #59](https://github.com/Abhijai10/Movie_Party/actions/runs/50684028675)
was run on that unchanged SHA. This supersedes the earlier *not yet run*
statement only for the original checkpoint. A result on that SHA is not
a hosted result for the repaired tree. Public release remains **NO-GO**.

| Job | Original run and narrow correction |
|---|---|
| [Ubuntu Frontend](https://github.com/Abhijai10/Movie_Party/actions/runs/50684028675/job/156395893359) | 887 passed, one test failed. The success-diagnostics test compared two separate wall-clock millisecond results and observed 622 vs 621. It now injects a fixed clock through the existing test seam and asserts both exact values, plus no error and clearing diagnostics. No runtime TMDB or cache behavior changed. |
| [Windows Rust](https://github.com/Abhijai10/Movie_Party/actions/runs/50684028675/job/156395893708) | Strict Clippy stopped on a redundant closure in the Windows-only browser-executable search. Use `filter_map(std::env::var_os)` with the identical environment names, order and path checks. On the installed Rust 1.98.0 **Windows MSVC target**, an extracted copy of that function reproduced the same lint on the original and passed on the fixed source. This was metadata-only with an inert Managed stub, not full Windows workspace/SDK, installer or runtime acceptance. |
| [macOS Rust](https://github.com/Abhijai10/Movie_Party/actions/runs/50684028675/job/156395893657) | **Success on the original pushed SHA**, including the existing hosted Chrome/CDP matrix: **10/10**, 0 failed and 0 ignored (18.79 s in that step). The standard Rust phase explicitly skipped 20 libmpv-dependent cases because no staged runtime was available on that runner; see the local runtime result below. The separate Ubuntu M31B visual step was not reached after the failing frontend test. |
| Version consistency and both advisory jobs | GitHub reported success on the original SHA. Job success is not a zero-warning advisory statement. Locks and workflow definitions were not changed. |

Local follow-up gates: focused TMDB **23/23**, full frontend **888/888**,
lint, TypeScript/Vite, source inventory and unchanged production budgets
**759.0/153.9/39.5 KiB**; exact Mac Rustfmt and locked strict Clippy.
The locked serial local workspace reported **1,583 passed, 0 failed and
17 ignored** across 28 summaries, with real staged libmpv (range, CALayer,
audio/tracks, encode and authorized two-runtime fixtures). Three unrelated
real-host Tailscale CLI probes were explicitly filtered. A fourth conditionally
real-Tailscale self-join case in the integration suite is included in the
harness count but not credited as physical or isolated acceptance; at
most **1,582** advertised passes belong to the remaining scope. The
Windows surface test binary still executed zero cases on macOS. Existing
ignored browser/soak/measurement cases remain unexecuted locally.
No hosted rerun or push was performed by this follow-up. The owner has the
next push; the exact new commit and staged tree are in the transcript.

## Hosted visual follow-up — run #60

The owner pushed the first CI repair, `c39547420ec0749f13d6f4c777687caa12e7f1ff`.
GitHub [CI #60](https://github.com/Abhijai10/Movie_Party/actions/runs/50686626418)
showed **Windows Rust and macOS Rust passing**, including **10/10** in the
separate original macOS Chromium media matrix. Version and both advisory jobs
reported success. Ubuntu Frontend passed **888 unit tests** and all bundle
caps, then failed in its separate **M31B themed visual** job. The only
retained original exception was `ENOTEMPTY` removing Chrome's owned
temporary `Default` directory. No visual artifact was uploaded. The
old `finally` waited on the browser leader or used a signal but did not
guarantee the entire session was quiet, and a recursive removal failure
could replace the underlying visual error. The exact primary Linux failure
was not able to be recovered from that overwritten log.

### Narrow harness repairs

- Retain the first error in the terminal and `failure.json`, with phase,
  partial case evidence and bounded stderr from only the controlled test
  process. Cleanup errors are secondary, separately preserved, and still
  fail the job. A profile is removed only when its tracked process and
  isolated session are quiet. Stop attempts target only the spawned child
  by its handle; no unrelated process or browser-profile sweep. Residual
  writers or uncertain session identity fail closed with the owned profile
  retained. Only a short `ENOTEMPTY`/`EBUSY` filesystem race on the exact
  original directory is retried, at most twice, and no assertion is retried.
- Locally reproduced primary fixture errors now remain visible: returning
  the React-mounted Home node through CDP by-value failed with
  `Object reference chain is too long`; only a primitive is now returned
  while the real DOM identity assertion remains. The public-embed wording
  expectation now matches the actual required public compatibility text.
  The exact phone theme value is checked after the replacement document
  mounts, so a transient null root cannot abort validation.
- On real managed headless Chromium, the raw WebSocket CDP path reached
  the first screenshot and timed out. The same pinned engine returned a
  substantial PNG using Playwright's inherited pipe. The visual harness
  now uses that dedicated Chromium control pipe (no debugging TCP port),
  processes split screenshot-sized payloads, and retains the same
  viewport/screenshot checks and failure exits. An independent loopback
  listener serves only the owned fixture; page navigation and request
  interception do not access user/provider sites. No installed browsers
  or personal profiles were opened, and no product UI/runtime, lock,
  browser permissions, workflow or ten-case media-test change was made.

### Verified before handing off

- Authorized T7-only official Playwright **1.66.0** managed Chrome Headless
  Shell **160.0.8195.19**, revision **1259**, on macOS. Fresh disposable
  profile; no accessibility/account/system-browser data. Exact final
  fixture run: **304/304** distinct visual cases (19 scenes × 8
  viewport/scale settings × 2 themes), full discovery and phone/cinema
  journeys, and **76 valid PNG artifacts** verified at the intended
  dimensions (38 each at 900×600 and 1440×900). No `mp-m31b-*`
  profile remains following exit. Four pre-fix local run records kept
  their original diagnostic without a masking cleanup exception.
- **12/12** focused lifecycle and pipe tests. Full pnpm 11.10.0 and
  Node 26.7.0 gate: strict lint, TypeScript/Vite build, **900/900** Vitest
  in 84 files, source inventory and syntax/diff. Budgets remain
  **759.0/153.9/39.5 KiB**. No Rust inputs changed; the just-verified
  hosted macOS/Windows results belong to the owner-pushed base.
- Independent owned managed WebKit 27.2: **76** palette/layout cases and
  **6** focused journeys also passed. Not installed Safari signoff.

The pinned Mac Chromium run verifies the actual fixture contracts and
screenshot transport but is not the exact Ubuntu job; the owner-pushed
follow-up must still finish the hosted Ubuntu 304-case visual matrix and
upload its evidence. No subsequent push, CI dispatch, package or #20
occurred in this follow-up. Physical and public-release signoff remain open.

## Hosted visual follow-up — run #61

The owner pushed `f94ef3b96769c6b71d852681410045a1e459412e`.
[Hosted CI #61](https://github.com/Abhijai10/Movie_Party/actions/runs/50692034803)
finished **5/6**. Both Rust platforms succeeded, including all **10**
original macOS Chromium media cases; version consistency and both
advisory jobs passed. Ubuntu 26.04 Frontend passed **900/900** unit
tests and the existing bundle budgets, then failed in the separate
M31B visual matrix using full Chrome **159.0.8154.58**. The verified
[visual artifact](https://github.com/Abhijai10/Movie_Party/actions/runs/50692034803/artifacts/17392801758)
retains **42** completed cases and **38** screenshots: both themes at
900×600 passed, then the second Watchlist visit (case 43, dark,
960×600) failed at `mount watchlist: Runtime.evaluate timed out`.
The original discovery and phone/Cinema flows passed, and cleanup no
longer masked the primary result.

### Reproduction and scope of repair

- The exact full, official **159.0.8154.58** browser archive verified
  against Google's published archive size and checksum, extracted and run
  unmodified from dedicated T7 scratch; no personal browser, profile,
  account or Keychain used. Mac arm64 is not the hosted Ubuntu amd64
  environment. No disposable T7-backed Linux environment was established.
- On Mac the unmodified selector/ready behavior also failed after **122**
  cases: the provider scene was mounted and responsive, then the
  `document.fonts.ready` evaluation failed to settle. A second traced
  replay using a short synchronous readiness probe reproduced the
  specific dark 960×600 Watchlist failure after **42** cases. All 100
  evaluations were answered; Cormorant Garamond and Outfit stayed
  loading for the full probe, and no WOFF2 request for that document
  reached interception or the fixture server. Merely replacing the
  ready promise with a status poll did not fix it. A separate warm
  exact-version run passed, so the problem is intermittent.
- Disable the browser HTTP cache only for the one owned, intercepted CDP
  fixture page. The old selector and actual `document.fonts.ready`
  gate remain, as do both original journey sequences, all **304**
  layout cases, all **76** captures, their thresholds and original
  deadlines. Failure stages now separate document mount from font
  readiness and identify the theme/viewport. No workflow, production
  renderer, product CSS/font files, dependency, or browser protection
  changes. No request is satisfied by fallback font bytes or a bypass.
- This is a **cold HTTP-resource visual matrix**. It does not assert
  warm-cache reuse under many intercepted test navigations or
  certify production warm caching in other engines. The remaining
  internal Chromium cache/interception cause was not established beyond
  the observed warm-vs-cold fixture behavior.

### Verified local candidate

- Three cold-resource runs on the exact Chrome version passed **304/304**
  each: traced status probe **55.95 s**, matched original promise
  **57.89 s**, and final uninstrumented repository matrix **51.90 s**
  (with a T7-only local binary launcher). Each yielded **76** intact
  PNGs, 38 each at 900×600 and 1440×900; structure, CRCs, dimensions and
  matrix uniqueness were checked. No profile was left behind.
- A real local WOFF2 barrier intentionally kept the original ready gate
  pending while fallback text was already visible. Releasing the actual
  bytes loaded the intended face and settled the gate. This was not a
  test using the owner's browser or external resources.
- Node **26.7.0**, pnpm **11.10.0**: lint, TS/Vite build, **900/900**
  Vitest in **84** files and original **759.0/153.9/39.5 KiB** measured
  JS/CSS/largest-asset budgets all passed, plus syntax/diff checks.
  Rust, media tests and lockfiles were unchanged.

The owner must push the narrow local candidate and run its exact hosted
Ubuntu check before considering this item closed. These results do not
certify packaging, installed Safari, physical devices, or public release.
No new remote write, hosted dispatch, package or #20 was started by this
follow-up.
