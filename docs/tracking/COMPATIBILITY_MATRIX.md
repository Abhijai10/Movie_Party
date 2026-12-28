# Movie Party — Browser & Provider Compatibility Matrix

## M41H current source direction (local candidate; not a published package)

| Route | macOS | Windows | Boundaries |
|---|---|---|---|
| Local owned file, direct MP4/WebM | Native engineering observed | Source/package family, physical unverified | No browser or provider account |
| Finite clear fMP4 HLS | Narrow native profile; both peers Mac | Unsupported today, refusal required | No unrestricted HLS, DRM, live/adaptive or website |
| Official public YouTube IFrame | Synthetic API/room tests, live acceptance open | Same source; WebView2/physical open | Exact video, real gesture, provider embed refusal, one player, no ads bypass |
| Optional managed Chromium | Explicit fallback only; transactionally park a verified paused old owner for a bounded same-title/same-position in-app return; live browser acceptance open | Actual browser/OS launch unverified | Isolated profile, only already verified eligible fallback, never auto-open or auto-resume; synthetic handoff is not actual site proof |
| Chrome/Edge companion | Selected-file registration and scoped command contract local tests | Typed per-user registry source, fault adapter tests; real registry/browser unverified | Explicit registration, paired ≠ login; old clients read-only; no opaque/broken/protected source authority |
| Safari desktop extension | Separate unsigned scaffold / dry-run; load, signing and actual site permission HOLD | Unsupported | Phone remote is not extension proof |
| Safari iOS / Chrome Android phone page | Control-only HTTP remote; physical pending | Desktop remote owner separate | Not playback or desktop companion |
| TMDB | Synthetic metadata/key lifecycle | Same frontend; physical/current external API not exercised | No live credential, region result ≠ entitlement |
| Netflix/Prime/JioHotstar, other unsupported websites | External/manual only where provided | Same source, actual platform open | No provider session authenticated or synchronized playback certified |
| Arbitrary remote Web Cinema | Strict native isolation HOLD | HOLD | W1–W4 later; no generic browser/capture or account path implied |

The prior 0.9.13 package below is historical and unchanged by M41H.

## M40B (0.9.13) supported engineering matrix
| Route | Current status |
|---|---|
| Owned local files | Real bounded native decode and room engineering tests; physical Mac+Windows pending |
| Direct MP4/WebM | Verified native controlled-origin engineering route; real networks pending |
| Finite clear independent fMP4 HLS | Verified one native decoder on macOS only, guarded HTTPS and bounded byte index; no keys/live/adaptive/DRM |
| Eligible YouTube | Official IFrame route only; live eligible video/account/physical acceptance pending |
| Vimeo official embeds | Publisher-authorized possibility researched, no verified secure desktop integration |
| Netflix / Prime Video / JioHotstar | No verified compatible in-app playback/entitlement; explicitly external/manual where available |
| Arbitrary remote Web Cinema | Deferred: failed strict process/network-isolation gate; never advertise supported |
| Windows native, phone Safari | Separate package/physical gate pending; no fabricated support |
Historical entries below are prior observations, not claims for 0.9.13. See [exact release and physical acceptance](../M40B_RELEASE_ENGINEERING.md).

Created 2026-12-09 by batch M0A. This matrix states what Movie Party actually
supports — not what providers claim. PRD §110 defines "supported": observed
working, on a named OS and date, with the failure half also handled.

**Current direction (prompt #08):** the target is authorized in-app playback.
Historical browser and provider rows below are records for those routes, not
endorsements of browser-first behavior, subscription integrations, or current
platform support. See the [#08 direction matrix](#prompt-08--playback-direction-and-evidence-boundaries)
and [acceptance plan](../P08_REVISED_MASTER_REPORT.md).

**At the M22A release candidate (2026-12-13):** no row below was re-observed at the
release commit. The last live provider observation is the Y1 YouTube check on
2026-10-26; the ten-scenario browser matrix remains `#[ignore]`d because launching a
browser on the owner's Mac is barred by the project's testing rule. Treat every
"SUPPORTED" row below as carried evidence, not as a result at this SHA, and see
`docs/M22A_REPORT.md` for the release verdict.

## Browsers (the extension's control surface)

| Browser | Status | Notes |
|---|---|---|
| Chrome (managed profile, launched by Movie Party) | **SUPPORTED** — macOS live-verified (Y1, 2026-10-26); automated elsewhere | The only sanctioned path. Movie Party launches its own managed Chrome profile; user profiles are never touched. |
| Chrome (user's own profile) | NOT SUPPORTED by design | Managed profiles isolate provider state; sharing a profile would couple sync to the user's logins. |
| Edge / Brave / Chromium forks | NOT IMPLEMENTED | MV3 extension would likely work, native-messaging host registration is Chrome-specific today. |
| Firefox | NOT IMPLEMENTED | Different extension model. |
| **Safari** | **PARTIALLY IMPLEMENTED — sources compile; never built, loaded or paired** | `safari/` and `scripts/make-safari-extension.sh` exist. M18B found and fixed two compile-blocking defects in the bridge (MP-094) and a packaging defect that built the converter's template app without our entitlements (MP-095); both Swift sources now type-check against macOS 27.2 SDK and the packaging logic was exercised against a stubbed converter/`xcodebuild`. No real build, load, enablement, permission prompt or pairing has happened — this machine has Command Line Tools only, and Xcode is the owner action (`docs/M18B_REPORT.md` §2). Do not advertise Safari control until PV-H records a real build and load. |

## Providers

| Provider | Adapter | Automated coverage | Real-page evidence | Real sync evidence | Verdict |
|---|---|---|---|---|---|
| YouTube | `YoutubeAdapter` + IFrame driver | yes | **LIVE-VERIFIED** (macOS, 2026-10-26): player detected, real `currentTime`, pause accepted, seek moved the playhead | not yet on two devices | **Supported (single-device verified)** |
| Netflix | `NetflixAdapter` | yes (localhost fixtures) | **none — never loaded a real page** | none | NOT YET SUPPORTED (MP-021) |
| Prime Video | `PrimeAdapter` | yes (localhost fixtures) | **none** | none | NOT YET SUPPORTED (MP-021) |
| JioHotstar | `HotstarAdapter` | yes (localhost fixtures) | **none** | none | NOT YET SUPPORTED (MP-021) |
| Generic (any URL) | `GenericProviderAdapter` | yes | none | none | **EXPLICITLY NOT UNIVERSAL** — single visible tab, refuses to guess, no catalogue-vs-error signal (S11 UNVERIFIED). The master instructions forbid claiming universal website compatibility; this row is the statement of that limit. |
| Any provider, Shared/capture mode | — | — | — | — | GATED OFF by design (MP-013); Widevine/PlayReady pages commonly capture as black frames |

## Rules this matrix enforces

1. No claim of provider compatibility moves a row above without a dated,
   named-OS live verification (PRD §110).
2. Subscription playback always renders in the real Chrome window; the in-app
   IFrame player is gated to YouTube only, so a DRM stream can never be
   silently replaced by a black webview (`BATCH6` requirement 10).
3. Each viewer plays in their own managed profile; accounts, entitlements and
   regions are never assumed shared (PRD §108).


## M11B status (2026-12-11)

No row changed in M11B. No real provider account was loaded against a packaged
build in this milestone, so every non-YouTube provider row stays where it was:
built, covered by automated tests where noted, and **not** live-verified. The
YouTube row's dated evidence is from the October single-machine run and was not
repeated. Treat this matrix as the maximum of what may be claimed, not as proof
that a release plays on any given account.

## M18A status (2026-12-12): generic websites

The generic row above stays "EXPLICITLY NOT UNIVERSAL", now with the negotiation
surface that makes that honest:

| Generic-link surface | Status | Evidence |
|---|---|---|
| Host publishes a versioned page descriptor (origin, path digest, generation, fingerprint, duration, capabilities) | **IMPLEMENTED** | 26 unit tests in `providers::generic_source`; descriptor redaction test |
| Guest receives it over authenticated QUIC | **IMPLEMENTED** | `tests/generic_source_negotiation.rs`, 4 passed |
| Compatibility: verified / metadata match needing confirmation / mismatch / live-unseekable / missing player / unsupported control | **IMPLEMENTED** | `negotiate()` rules pinned by tests; a mismatch cannot be confirmed (`MP-GEN-008`) |
| Generation guard against replaced media, reload, navigation, advert swap, temporary loss, revocation | **IMPLEMENTED** | lifecycle tests; adapter token failures closed |
| HTML5 direct media (`<video src>` / `<audio src>`) | **SUPPORTED where visible** | adapter tests; real-browser matrix unrun here (MP-084) |
| A page with several elements | SUPPORTED — requires the user's explicit choice | adapter tests |
| Cross-origin iframes | NOT INSPECTED (browser security) | discovery reports only same-origin documents |
| Canvas / closed shadow-root / DRM players | NOT SUPPORTED, reported as a limitation | `WebsiteSupport::PlayerUnsupported` |
| HLS on Chromium | NOT SUPPORTED without a bundled player library — no dependency added | `canPlayType` probe; `HlsUnsupported`; M25B evaluated bundling `hls.js` and deferred it (MP-085: owner approval, licence/size/security notes recorded there). Such sources stay manual. |
| HLS on Safari | MODELLED, NOT VERIFIED — no Safari build exists | `WebsiteSupport::NativeHls` |
| Live / unseekable sources | LIMITED — manual synchronization only | `LiveUnseekable` |

No claim of universal website support is made anywhere in the app: the panel
names the specific limitation for the page the guest actually has open.

## M23A status (2026-12-14)

No row changed. No browser was launched and no provider page was loaded in
M23A; the release candidate is also 21 commits behind HEAD, so none of these
rows describe the current tree. Carried evidence stands exactly as written.

## M31A — Native invitation and delivery acceptance

| Surface | Status | Evidence still required |
| --- | --- | --- |
| macOS / Windows native invitation queue | Implementation and isolated queue checks; **installed behavior unverified** | Both platforms: friend and room IDs through cold launch, warm launch, minimized window, and second-instance activation. Include malformed/expired/revoked/own links, setup interruption, retained second link, and explicit stay/switch with an active party. |
| Chat delivery and retry | Loopback/model evidence only | Two installed builds: send twice deliberately, disconnect, retry the same failed message, confirm one visible entry and stable unread state through Ghost/Privacy. |
| Safari, paid-provider login, production playback | Unchanged; no new acceptance claim | Existing owner-run rows and physical acceptance remain open. |

## M31B — Appearance acceptance

| Target | Status | Evidence or next step |
| --- | --- | --- |
| Dark and Light semantic contrast and accessible controls | Local numerical/component checks passed | 22 contrast pairs, preference and accessible control tests; not a screenshot. |
| Desktop widths 900×600 to 1920×1080 and emulated 1.25×/1.5× | Hosted fixture matrix pending | Manual standard CI on exact M31B SHA produces `m31b-visual`. |
| Native Mac/Windows window, fullscreen/OS DPI, Safari and movie surface | Owner-operated, not run here | Verify actual installed theme startup and ongoing video with no account/Keychain access by the agent. |

## M32A: Existing-browser provider routes

| Route | Evidence | Not verified |
|---|---|---|
| Chrome / Edge existing profile | Opt-in unpacked packaging, one-browser host registration path, selective site permission, synthetic extension and stdio handshake, independent real room negotiation on loopback | Browser-installed pairing, permissions prompts, accounts, normal provider playback on two devices |
| Safari existing profile | Separate source and adapter; Safari bundle ID and entitlement intent; converter dry-run | Full Xcode build/sign/load, effective installed entitlements, actual Safari communication and provider playback |
| Managed Chromium and official YouTube | Existing fallback and official embedded route preserved; Movie Party does not silently switch to managed | newest real-browser matrix deferred |

## M32B — Search and room preparation

| Surface | Local result | Acceptance not run |
|---|---|---|
| Search, regional availability and official destinations | Synthetic TMDB response coverage; region isolated and unavailable results remain honest | Live catalogue/key, provider region and account entitlement |
| Guided host and guest readiness | Real runtime with isolated companion evidence, matched pause/seek, wrong episode refused | Normal installed Chrome/Edge and Safari player behavior, two physical devices, ads, account restrictions and player gestures |
| Local, official YouTube and third-party routes | Existing automated gates and ten browser media scenarios preserved | Ten real Chromium scenarios and Discovery UI fixture deferred to final hosted run |

## M33A — Room and rendition recovery

| Surface | Evidence | Not verified |
|---|---|---|
| Native macOS source staging and fallback | Authorized generated media, staged libmpv and FakeKeyStore; real native/range/rendition tests plus deterministic ownership scenarios | Physical SSD dismount/low-space, sleep/wake, long soak |
| Room creation and cancellation | Exact fake-source failure, guarded listener publication and cancellation, local and prepared-provider IPC | Owner-operated installed browsers and provider accounts |
| Remote and cross-platform room | Real loopback QUIC including mid-transfer guest → host and rejoin on the canonical rendition | Hosted Windows and external Tailscale devices |

## M33B — Call and phone remote

| Surface | Evidence | Not verified |
|---|---|---|
| Cinema social controls and pre-playback call | Rendered markup, shortcut/state checks, exact generation fencing, synthetic peer/capture/replacement and native media playback tests | Actual packaged WebView keyboard/focus, native permission prompts, audible two-device call, wireless handoff |
| Phone remote | Real bundled HTML/CSS/JS, isolated native phone HTTP suite and fake projected data. Desktop serves authorized private address only; no Android/iOS application or service worker. | iOS Safari and Android device pairing, QR scanner, touch/shortcut behavior, private Tailscale reachability |
| Hosted visual fixture | Actual control markup and real mobile assets extended in existing CI fixture | Running the hosted visual/browser matrix; deferred to final workflow |

## Prompt #08 — Playback direction and evidence boundaries

No route or platform was newly verified in this documentation batch.

| Route | Current evidence, not release signoff | Target and missing acceptance |
|---|---|---|
| Local media via native libmpv | Existing genuine Apple Silicon player, encoding/range and loopback tests at #07. | Keep the in-app first-party local path. Verify installed builds, platform-specific formats/controls and two physical participants separately. |
| In-app YouTube | Existing embed code and simulated control fixtures, with a historical provider observation tracked above. | Use the official supported embed for eligible videos, respect refusal and native ads. A live permitted video, actual packaged WebView and two-seat behavior remain separate tests. |
| Authorized direct video URL | Current generic-link flow includes a managed browser path; the presence of a `GenericWeb` adapter is not a native URL playback signoff. | Prove genuinely authorized compatible audio/video in an in-app surface, with duration, pause/seek, observed synchronization and truthful failures, using owned media first. |
| Authorized compatible website | Existing generic-browser fixtures and previous observations apply only to that route. | Only a supported integration or embedding explicitly allowed by the site/content owner. Prove in-app render and supported commands; origin, restriction and unsupported outcomes stay honest. No new site is marked supported. |
| Subscription provider discovery and account link | Existing browser preparation/discovery, synthetic regional metadata and provider identity tests do not prove entitlement, an official account link or in-app playback. | Only a supported official integration or permitted isolated provider-operated login. Verify each named provider per tested OS, route and authorized account/region before promoting. Otherwise report unavailable or offer an explicitly selected, supported fallback. |
| External Chrome, Edge or Safari | Existing companion/managed-browser state remains; desktop and Safari physical/signing checks are separately pending where recorded above. | Optional visible fallback only. Verify each platform/mode separately through normal consent; no auto-launch of a personal browser or profile use. |
| Shared cinema, chat and calls | Room-owned controls and call regressions were locally verified in #07; no new device evidence here. | Keep the same cinema and room behavior with all eligible routes. Actual two-device hardware calls, playback route handoff, hosted browser and physical pairing remain pending. |

A status must name its evidence level (source inspection, mock, isolated
fixture, real local component, packaged platform, or physical live run),
revision and the conditions tested. A mock, successful build, regional offer,
login redirect, declared adapter capability, or a single happy path is not
provider/platform verification.

## P3 — Connected Services (current product decision)

| Route | Current classification | Evidence not interchangeable with real service support |
|---|---|---|
| Netflix, Prime Video, JioHotstar on macOS/Windows | External first-party browser only. No linked account or in-app entitlement. No automatic navigation. | Regional metadata and a user opening its site establish neither a subscription nor playback. |
| YouTube public embed, macOS | Existing official adapter; direct-link preparation and authoritative publish verified with isolated observations. No account linking. | Live packaged player identity, embedded playback and independent two-device playback are unverified. |
| YouTube public embed, Windows | Same source/official API only; no Windows runtime acceptance. | WebView2 identity, video decoding, control and browser/OS behavior all need owner verification. |

See the [P3 platform matrix and acceptance gates](../P3_CONNECTED_SERVICES_REPORT.md).
This classification supersedes older assertions about the currently offered
provider routes; earlier measurements remain historical.

### M38 — Authorized provider and exact title decisions

See the updated [official-source capability matrix, accepted scope and held requirements](../M38_CONNECTED_SERVICES.md). Local metadata/discovery, explicit external title/home handoff, managed profile cleanup and current public YouTube adapter evidence are separate from subscription login or catalog playback. Current account state is UNLINKED for every service. Legacy protected-service synchronization is not admitted even when an older peer or a paired extension supplies a schema-valid title. Typed/current YouTube observations and existing native direct-source routes remain available; confirmed source recovery retains the room. Finite clear native HLS is the separate guarded preview profile in [M37B_CLEAR_HLS_VOD.md](../M37B_CLEAR_HLS_VOD.md). No arbitrary remote Web Cinema, service-certified live playback, Windows, packaged or real two-device release acceptance.

## A2 — Performance and resilience

| Environment | Latest evidence | Still unverified |
|---|---|---|
| M2 macOS, actual bundled libmpv software rendering into CALayer | Strict local 1080p/30 FPS and encode gates; repeatable paused CPU improvement; real local cleanup and short soak | Packaged startup, system sleep/reconnect, true 4K/load behavior, physical display/call, multi-hour soak |
| Windows software GDI/WebView2 | Same library-side no-frame guard, no platform presentation redesign | Windows runtime, Chromium/Edge/Safari product matrix and physical hardware |
| Web shell | Smaller eager Home graph at the unchanged aggregate budget; isolated first-load/errors | Native app timing and DOM commit/paint; installed or hosted browser not run |
| QUIC flow and snapshots | Same wire authority, ordinary mixed-transfer and eight repeated socket-release workloads | Shaped WAN/device timings, hardware capture scheduling, full app IPC overhead |

### M32A amendment — optional fallback only

| Route | Local status | Release and physical work |
|---|---|---|
| Public YouTube → optional managed Chromium | Prior verified in-app selection on the same device plus later local compatibility failure; separate user action, exact current adapter and no synthetic Ready. | Real external window and provider observations pending. |
| Explicit default-browser/website opening | Manual only. No automatic browser, transfer or synchronized video acknowledgment, and room chat/call retained. | Physical owner-operated device and site only if permitted. |
| Existing Chrome/Edge companion | Protocol, tab selection and real local coordinator path validated in fixtures; no verified P3 YouTube player ID in current reports. | Do not advertise synchronized P3 browser playback from this evidence. |
| Safari companion | Not built; SDK source/dry-run and synthetic Safari route verified separately; no physical verification. | Full Xcode converter/signing, actual Safari pairing and separately authorized player check. |

### M32B amendment — catalogue and Continue Watching

| Component | Local scope verified | Outside this checkpoint |
|---|---|---|
| TMDB metadata | Movie/series identities, exact episode response, regional movie/series/season offers, attribution and no generated deep links. Synthetic public catalogue data only. | Live authorized TMDB account, current regional availability per service and per-episode entitlement. |
| Local/Direct/Public YouTube continuation | Manifest-rechecked local history, fresh authorized direct URL, exact public video recheck without synthetic seek. | Installed and cross-device playback acceptance. |
| Website/legacy provider continuation | Manual room or explicit saved official title, never guessed playback or a verified connected account. | Browser/device/provider acceptance, actual authorization or watch-position restore. |

### M33B amendment — visible modes and communication

| Surface | Local scope verified | Not signed off |
|---|---|---|
| Room screens and app fullscreen | Room-owned call identity, synthetic receiver lifecycles, labelled room controls and official embed permission boundary | Actual packaged fullscreen, hardware camera/mic in both themes and two-device peer acceptance |
| macOS native picture-in-picture | Existing native video layer, real window-state type and standard return control; no second capture owner | Actual PiP window operation; call tile/stream stays in the main app, not in native PiP |
| Web embed, manual site and secondary platforms | Public YouTube source/room fixture and explicit manual website do not share capture or narrow owner access; no automatic external launch | Actual YouTube/installed browser/phone; no arbitrary embedded website or Windows native PiP |

### Private 0.9.10 engineering packages (d9e1d0a9b3f8)

| Surface | Verified at this source | Not claimed |
|---|---|---|
| Apple Silicon Mac | Actual .app ZIP, arm64, 13 bundle- or system-resolved native dylibs, ad-hoc signature, four external subtitle demux formats and real MP4/WebM on the exact packaged runtime | Apple notarization, physical install/launch, full-length movie, hardware call capture or actual browser/device tests |
| Chrome and Edge | Tested unpacked extension files/version plus native-host mode in the desktop binary | Browser store install, authorized provider-account playback, real companion permissions and pairing |
| iOS Safari and Android Chrome | Same HTML/CSS/JS embedded in desktop and in exported phone remote ZIP | Browser/phone live pairing and standalone video playback |
| Windows x64 | Private RC #9 exact-source NSIS, unsigned; x64 desktop executable, libmpv, notices, native-host/deep-link registration strings and checksums independently inspected | Actual installation, registration, first launch, native playback and real devices |
| Safari extension | Two proper macOS Xcode targets, Swift type-check and 11 exact shipped extension resources | Authorized signing for both targets, actual installation, Safari permissions and pairing |

See [private engineering report](../M35B_PRIVATE_TEST_PACKAGES.md), installation guide and separate owner checklist.

The [independent final acceptance](../M35_FINAL_RELEASE_ACCEPTANCE.md) distinguishes the actual browser fixture, standalone WebKit feasibility, native bundled runtime and physical platform/entitlement results. The private 0.9.10 package matrix above is not release certification.

## Current synchronized-readiness protocol
The supported positive path for this change is same-version host and guest. A current host requires the scoped readiness message; an older peer cannot certify readiness using an unscoped message. Do not interpret same-machine authenticated QUIC or bundled native MP4/WebM tests as mixed-version, real provider-account, Windows install, or physical-WAN acceptance. [Verification report](../M36A_PLAYBACK_CORRECTNESS.md).

## Guest cache format and transfer
The v2 disk layout is local to each machine; the wire chunk format is unchanged. Verified local macOS loopback and native decoder evidence is recorded [here](../M36B_CACHE_DURABILITY.md). A complete old cache can migrate once by full-content verification; an old partial cache retains whole chunks inside independently verified fingerprint edges and refills all other unproven chunks. Physical media failure, multi-device WAN behavior and the Windows filesystem are not implied by this gate.

## Room communications verification
Same-version desktop endpoints have scoped signal envelopes and host reaction receipts. A bound modern peer rejects unbound stale signaling; old peers are not certified for mixed-version calls or confirmed reactions. Chromium local generated-device endpoints exercised two-way media, Privacy/rejoin and Ghost. A local iframe tested ownership/fallback; no real provider account, OS sleep, Safari, Windows or physical camera/microphone compatibility is claimed. [Detailed evidence](../M36C_COMMUNICATION_LIFECYCLE.md).


## M41W1 scoped link capability (local 0.9.13 candidate, not published)

[W1 dated origin/operator and five-clause verification](../M41W1_LINK_AUTHORITY.md): one native decision for authorized direct-file/eligible official player/manual source preparation, current scoped room/guest and saved/selected source. Actual macOS staged native 1,731/0, frontend 987/0; 320 owned synthetic Chromium visual cases and focused existing managed WebKit 24+56 assertions. Named Cinejoy origin left aside at owner direction; no app action. Catflix/7Movies exact public origins and provider authorization remain unresolved. Additional publisher-authorized Vimeo/PeerTube documented routes are research only. No unknown-origin auto-enrollment or arbitrary website playback. W2 HLS full-length/Windows source support, W3/W4 official authorized player and strict native isolation are separate requirements. MP-W1-WK-01 originally failed after 76 themed fixtures. A real managed WebKit reproduction identified a null fixture reply; malformed-response handling and stale test-only fixtures were repaired. The full managed WebKit 27.2 replay then passed 76 themed cases, six original focused journeys and separate null-response recovery at the unchanged limit. This is not installed Safari acceptance. Actual Safari containing-app/signing, physical Windows/devices, actual provider accounts/region, WAN/tailnet and public release remain HOLD. Owner's installed prior 0.9.13 and main unchanged at this checkpoint.
