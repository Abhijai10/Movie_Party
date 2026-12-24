# M40A — Independent product audit

Baseline: `0f53850d3962bcf6a765224da92729301bd5c31b`, isolated
`hardening/movie-party-m36-m40`. Owner main, installed Mac/Windows products,
release channels and owner data are untouched. This is an audit of the actual
current source, not a recertification by previous milestone labels. Feature
freeze; no packaging. No live protected media, subscriptions, unapproved
browser, real tailnet, camera/microphone or visible test window.

Authoritative inputs: original Prompt 9, the 19 audit issues (A01–A09/B01–B10),
PRODUCT.md, PRD and UI/UX specification, requirement/issue/feature/
compatibility/physical validation ledgers, latest M36/M37/M38 owner
amendments, and the approved clear bounded HLS replacement scope. Earlier
reports are test leads and historical context, not proofs for this SHA.
M37B/C's unrestricted native Web Cinema is expressly deferred after actual
isolation rejection; only the approved native finite clear HTTPS fMP4 HLS and
MP4/WebM, eligible official YouTube, and explicit manual fallback are current
supported playback routes. Subscription-provider catalog results never imply
the user's entitlement. No rented service, no new playback authority.

## Pass 1 — requirement → actual product entrypoint → backend → test

Read actual React source, Rust Tauri handler list and runtime/transport/store
code. The following is a path-based traceability matrix, to be revisited with
fresh final gate receipts; no status is assigned merely because a symbol exists.

| Journey / requirement | Actual production entry and side effect | Applicable tests and limits |
|---|---|---|
| First launch, profile, requirements (R-001/002/003/023, onboarding) | Tauri setup in lib.rs starts one app, SQLite/identity, pending invite queue/scheduler, installs snapshot emitter; FirstRunView → get_prerequisite_statuses; AppShell boot/read/subscription gate, Settings display name → set_display_name persists existing identity (no new key on rename) | App/initial snapshot and FirstRun/boot/identity SQLite and migration tests; separately isolated fresh DB participants. Physical first launch, native permission dialogs and installed package not exercised. |
| Tailscale readiness and partner setup (R-020/023, R-165) | TailscaleSetupView, PartnerConnect/OnboardingWizard → readiness and strictly enumerated official setup actions, native local state/reachability; join/create validate private endpoint and identity before QUIC | Tailscale setup/access/wizard, loopback s02 actual runtime verifies failed readiness creates no invite; actual tailnet/OS route not tested. |
| Friend invite, native room join/leave/reconnect (R-020/186–188) | FriendsView, IncomingInvitation, JoinPartyView → signed friend exchanges and deep-link queue, join_party authenticated QUIC/TLS fingerprint + peer identities, scoped role/room generation; native invitation switch confirms exact old room | Deep link and invite routing, warm and cold join, real isolated multi-runtime QUIC, expiry/replay/revocation and duplicate invitation tests; physical other device deferred. |
| Local native playback/sync (R-010–015/021/022/030/035) | CreatePartyView owned creation, Lobby/ReadyCheck genuine current-source readiness vote, ReadyCheck's same-decoder offscreen native frame proof, confirmed countdown, CinemaView attach/resize/detach, one RoomPlayback authority, QUIC manifest/cache/range, operation-scoped actual host clock, track/subtitle APIs | Native real files and layers without visible windows, actual range/render/audio/EOF/episode/rendition, repeated group transport plus stress scenarios. Physical device/4K/WAN/long real viewing separate. |
| Direct progressive MP4/WebM and clear HLS | Paste video link → route classification → create_owned_party Link / supply_direct_video → vetted HTTPS source identity/lease, real native fixed byte callback, no nested decoder URL traffic; exact HLS playlist/key/map/object, finite bounded VOD and unsupported cases fail closed | Native guarded transport/identity/redirect/range/EOF, HLS real decode/seek/strict parser and per-object tests, compiled Paste Link and guest same-source/refusal paths; actual protected content excluded. |
| Eligible YouTube | Owned Youtube preview/party only after exact ID/selection; YoutubeRuntime and bridge, official IFrame, selection-bound native attach/event/ACK; explicit authorized managed fallback only, no unverified generic URL | Headless pinned fixture bridge, observation pump, consent and stale source/action/readiness tests, headless compiled user journey. Actual third-party live embed/entitlement not replicated. |
| Verified Web Cinema | No arbitrary remote in-app page enabled; original unsafe native WebView prototype failed local TCP isolation. Current ManualWebsite room explicitly does NOT control separate playback; public HTTPS page action requires explicit main-window intent | Real synthetic isolated manual route/state, destination policy, no arbitrary managed launch (M40A-F01). Original M37B/C HOLD, not called supported. |
| Connected provider routes and access | Settings Connected Services and StreamingPartySetup/Discover/Home → capability state, official external provider URL (canonical parser), provider-account readiness/expiry policies; backend authorized managed sessions restricted to YouTube; explicit separate website, no provider entitlement/credential copy | Provider workflow JS/production native admission and independent account/provider states. Netflix/Prime/JioHotstar/Vimeo subscriber or publisher-specific browser integration not certified/advertised in-app. |
| Calls, chat, reactions, devices (R-033/040/041) | AppShell sole room call lease/RoomCallAudio, useRoomCall + peerMesh scoped acquisition and addressed signaling, call mode/device settings and explicit native capability; chat IDs scoped to room; receipt-backed reaction and limiter | Real headless synthetic RTP both directions, no owner hardware; actual authenticated room chat/group/call protocol, guard stale revisions, capture denied/ended, Privacy. |
| Ghost / Privacy (R-034) | RoomModeControls/Settings → session-scoped set_ghost_mode/set_privacy_mode; privacy retires native call intent/capture, UI hides private content without acquiring automatically on rejoin | Room modes, actual synthetic acquisition denial/held promise/revocation/rejoin, UI snapshot fixture; physical OS camera permission not run. |
| Theme / compact Cinema | App theme + persisted style state, Cinema sizing and floating controls, native commands for surface lifecycle, Tauri fullscreen command | Pinned headless visual scenarios and compiled UI viewport/resize/restore. Actual native OS fullscreen/minimize physical compositor tests not run. |
| Continue Watching (R-121) | Home rail → exact local/authorized source resume and position before create; interrupted history captured on room retirement, SQLite ordering, durable retention/dismiss | Restart DB, exact file identity, episode/source mismatch and old callback assertions; actual two-file sample and restart. |
| Watchlist, schedule (R-031/120/170) | WatchlistView, Home scheduling/guest invitation UI → local SQLite/peer sync + tombstones, selected scheduled friend, host-authoritative schedule answers via native QUIC; reminders/preload state | Watchlist atomic merge and guest/host actual transport; M40A targeted schedule answer checks; no OS notification visible run. Offline scheduled friend is local plan, not proof of remote invitation delivery. |
| Phone pairing, permissions and revocation (R-128) | MobileCompanionSettings → private native listener/pair code, restricted HTTP parser/auth, per-action capabilities, room and durable grant, same canonical playback rather than new player | Real loopback HTTP tokens/expiry/revocation and hostile ordering tests; physical phone/WAN not certified. M40A concurrency defects under repair. |

Pass 2 and scenario results recorded below as tests conclude. Incomplete
physical acceptance is kept distinct from reproducible supported-path defects.

## Pass 2 — independent adversarial analysis and red evidence

| Finding | Severity / actual mechanism | Independent evidence and current disposition |
|---|---|---|
| F01 legacy arbitrary browser surface | High: registered old launcher with no product UI caller and only host-name shape test; locally supplied arbitrary navigation could use any existing managed Chrome session, not necessarily an eligible generic room/device, and replace/navigate a supported provider. | Source-contract red, no unapproved connection attempted. Stable MP-WEB-007 compatibility receipts for obsolete launch/shared/local navigation; existing guarded direct, explicit manual and eligible YouTube unchanged. Direct native handler negatives + 89 frontend cases targeted. Original M37B/C remains HOLD. |
| F02 phone grant publication ordering | High: narrowing advanced in-memory epoch before releasing commit gate and writing durable mask, allowing a fresh capture at new epoch against old rights. | Exact original red (new grant capture against old DB rights still accepted after durable narrowing). Gate only phone command commits, durable write then epoch before gate release; runtime mutex not held while writing. |
| F03 phone room stamp authority | High: unrelated concurrent desktop Pause could take the shared mobile stamp between authorization and actual effect, allowing stale phone chat to mutate state while even returning HTTP 409. | Exact original red. Stamp bound to dedicated HTTP worker for full commit lifetime; desktop cannot consume it; stale refusal does not write into new room; failed response not recorded as successful dedup. |
| F04 schedule invitation, cross-room mutation, and false receipt | High: unscoped host broadcast, any authenticated guest updates guessed schedule ID, even another local plan; ACK broadcast before host persistence; guest clears marker without durable update; conflicting late answer reverses accepted state. | Actual old three isolated runtimes: unrelated prompt true, wrong guest changed true, cross-room change true, guest durable false, changed answer overwrote true. Addressed offer/update/cancel/progress, fail-closed missing live target, host exact room/invitee conditional transaction before ACK, durable guest echo + reply, conflicting/old/replayed create no overwrite. File path not broadcast as a remote reference. Guest retry remains visible if disconnected/refused or DB error. No offline delivery claim. |
| F05 replaced/removed transport authority | High: generic authenticated request validator checked sender and local sequence only; unlike provider or scoped Ready, it did not require still-current seat. Separate ban and seat operations allowed a claim/remove race, and live-map replacement could register an older handle. | Source trace + new direct authenticated-seat regression. Current seat mandatory, synchronized removal/claim ordering and generation-bound live transport/host callbacks; old connection is closed, current one preserved. |
| F06 group relay isolation and ordering | High: non-chat guest-relay counters advanced single peer playback watermark, and raw peer social frames reached a third guest before host's ownership filter. Addressed call signaling hit unrelated connections. | Path trace and nonvacuous actual group spoof/high-counter scenario (pending final runs). Only host sees guest storage proposals; new peers also reject nonhost proposals locally; guest relay counters do not consume host canonical operation watermark; replay/order remains checked per authenticated connection with monotonic buffer observations. Addressed forwarding exact. Host rebroadcast remains canonical. |
| F07 active-cache removal allegation | Disproven by source: retention deletion actually uses existing cache writer lease; active cache and export paths validate containment and lease/bytes, not arbitrary unlink. | Recheck existing real fault/integrity/retention regressions. Current root remains scoped. No physical SSD fault injection on user's drive, only disposable IO tests. |
| F08 stale joins from browser/UI | Source trace: owned creation/cancel captures generation and rejects late publish; return_home ends and increments before late join can publish; latest snapshot watermark rejects stale revisions. | Existing exact real room/cancel/rejoin regressions rerun. No claim that physical OS events are fully certified. |
| F09 release publication ordering/signing | Confirmed outstanding earlier B09 and MP-220/221/222. | Read-only current workflow/packaging audit, separate M40B exact release-engineering scope, no public/private build promotion here. Wider release remains NO-GO. |
| F10 arbitrary Web Cinema and actual subscription playback | Externally blocked/accepted limitation for the revised scope. | Prior native isolation TCP failures, retained official/manual alternatives only. No arbitrary internal browser/player enabled; no live account, DRM or private provider data. |
| F11 physical/packaged/device/WAN endurance | Externally blocked at local current source. | Distinguish controlled synthetic cases, actual local native decode and network, actual OS/peer permissions and unrelated physical acceptance. |
| F12 native start alignment and actual host clock | High: current-source readiness did not prove alignment to the canonical target; late member with valid headroom at 0 started 4.0–4.2 seconds behind the room. Deadline picked before preparation could expire, clock result overwrote host origin, ideal commit clock diverged from actual native startup. | Original three-real-native feature scenario red retained. Scoped guest paused exact seek/readback, fresh headroom, all current seats' target votes, full post-quorum lead, guest-clock-only offset, current native host observations (2 Hz maximum, exact operation and sample time), actual observed-time drift. Corrected earlier exact 14 actual intervals P95 and max ≤200ms, no averaging across intervals. Final stricter ReadyCheck scenario also passes all 14 real intervals, P95/max ≤200ms. |
| F13 real native readiness before Cinema | High: actual initial ReadyCheck accepted the selected file/range handle before local decoder opened (Cinema mounts after countdown); attached layer alone was not proof of valid decoded video; the path could claim readiness or restart a different native timeline after countdown. | One cancellable source/decoder-scoped offscreen software libmpv context, successful real frame, video geometry, actual duration and fresh headroom before native ballot; attach adopts same decoder, ReadyCheck preview/episode surface removal preserves context, no surface-zero frame display. Fake protocol test constructor explicit, shipped normal runtime requires proof. Final stricter actual run refuses both invalid-source and attached-invalid cases, confirms Back cancellation, and both features adopt exact prepared decoder instances without reopening. |
| F14 first-process countdown and false UI handoff | High: proposed deadline treated as confirmed, initial monotonic origin 0 gave a zero wall projection, and frontend wall timer could enter Cinema before actual native Play. | Preserve original 3s initial countdown from confirmed quorum, guest calibrated wall projection, legitimate zero-origin unit assertion, actual native state triggers Cinema once. First strict actual initial deadline test failed on origin-zero; fixed guard using wall sentinel. Minified actual ReadyCheck component both themes passes expired proposal/elapsed wall/room-only/native-commit once; Final actual count down confirmed identical host/guest deadlines, 3.043s/3.033s from Start through actual commit. |
| F15 manual episode readiness and cancellation preservation | High regression risk: actual manual IPC called synchronous host-play immediately after source load, whereas genuine native frame proof can legitimately remain pending. Also the old fixed 400ms commit lifecycle test was shorter than the new real ≥750ms post-quorum lead, leaving stale controls vacuous. | Manual and natural EOF now share one bounded 45s readiness wait, with claim before spawning, transition/room/playback scope, explicit Back cancellation revision even during source loading, one marker per current transition and no premature refusal or playback. Existing lifecycle controls assert the renewed actual deadline and wait beyond it. Exact new strict real episode cancel/retry + surface adoption/EOF and complete final matrix pending. |


No production code path or test has been changed to open a third-party
protected stream, bypass platform/security boundaries or invent readiness. The
unchanged Watchlist CRDT permits collaborative edits among the room's trusted
participants; the relay boundary now requires host merge before dissemination,
without silently changing its LWW/offline convergence model. Social ownership is
stricter: the host's existing per-sender filter now cannot be bypassed at an
other guest's receiver.

## Scenario fixture and thresholds

Two generated original silent H.264 feature-duration fixtures:
4,500 seconds each, 22,500 frames each at 5 fps, 160x96 (13,965,010 bytes)
and 176x112 (16,213,127 bytes). Different exact file identities. These are
deliberately tiny and not performance proxies for 1080p/4K. The explicit
three-runtime CALayer fixture has no window, uses local QUIC, separate fake-key
identities/SQLite/cache, actual player state, active late join, real source
identity, multiple position seeks, repeated pause/resume, transport
reconnect, actual resource retirement, and fresh runtime durable history.
It samples feature-length timelines, **not** 150 minutes of wall-clock viewing.

Existing physical validation matrix: P95 drift ≤250 ms, severe max drift
≤700 ms (existing hard-correction threshold), positive native player
advancement, genuine ≥5s readiness, no test-only buffer in actual decoder
scenario. Each step has a bounded wall deadline; timeouts/failures reported
as such. Native accept/recovery should use the measured same-machine
control, not a forged position or false success. The existing controlled
strict startup budget remains 3s; debug/deps resource enumeration must
not be confused with packaged-app performance. Actual WAN recovery ≤5s,
physical sleep/wake, platform fullscreen/minimize, high-bitrate and long
real-time performance remain distinct gates. No owner hardware state
changes performed to test them.


## Focused actual production sequence (green before broad gates)

Explicit local-only scenario executed on the exact current code against the
two original generated feature-duration fixtures; **113.19s**, one pass.
Both invalid file and invalid attached preview were refused by the actual
decoder; a cancelled ReadyCheck did not vote late. Both peers prepared the
selected exact source in their single native decoder while headless, then
confirmed the same host execution deadline. The observed initial lead was
2.951/2.949s after polling; Start-to-actual-commit was 3.043/3.033s. Cinema
adopted the exact decoder generation on both devices without reload, and
later the third guest adopted its own already-prepared decoder. The complete
create/prepare/invite/3s countdown/attach workflow took 9.973s and 7.275s;
these workflow times are not the isolated first-frame performance gate.

Across 14 independent intervals (20 samples each, actual libmpv timelines
collected generally below 1ms, occasional few ms), both initial pairs had
P95/max 0/0ms, both late-join groups 200/200ms, all eight seek intervals and
both reconnect intervals ≤200ms P95/max, without averaging away failures.
Four long seeks per film landed in 0.972–1.201s, actual late arrival recovered
in 3.865/3.972s, reconnect 1.720/1.659s, room resources retired in 23/2ms;
both histories survived fresh runtime restart. UI snapshots are sampled on
independent update cadences and reached up to 800ms position projection
spread in one interval despite actual movie timelines ≤200ms; these are
reported separately, not represented as identical UI clocks.
The earlier exact red 4.2s late join and zero-origin visual deadline failures
are preserved in evidence. Intermediate exact frontend 939/939, lint/TS/build/control
index green, original JS 778239/778240 B, CSS 163667/163840 B. Minified actual
ReadyCheck component proves confirmed-vs-proposed and actual native commit
handoff once across both themes. Full ordinary native/regression, strict
Clippy, measured performance and final audit verdicts follow before acceptance.

Intermediate exact local commit e0f8cfc1d8965452e63eafa5ba222afebf51cafc: complete native target build succeeded. Actual existing real episode, rendition, audio, EOF, native surface, playback, range, SW frame and two-person binary gates passed while independent native unit matrix reported 1526 passed and one existing positive lifecycle fixture failed because it asserted before the renewed deadline. Recorded and repaired all four corresponding positive/stale control timings to wait past the actual scheduled deadline, never reduce the product's lead. Final exact broader retest follows the narrow manual episode preservation patch.


Intermediate broad source e0f8cfc1d8965452e63eafa5ba222afebf51cafc (exact binary clones): 1,658 ordinary passes, three failures (early positive lifecycle countdown fixture, seek-with-resume, starvation fixture), 22 ignored and six filtered; six isolated passes, one repeat real three-seat scenario failure. The actual late-third-guest repeat stopped during paused-frame preflight after a host Pause. Native preflight holds the decoder mutex while range reads need the room mutex; the existing synchronous Pause/readback could hold the latter waiting on the former. The new path does not redundantly Pause the exact owned paused preflight, and decoder observation is nonblocking. An explicit controlled contention test must prove this, alongside the actual repeated feature. The SEEK flow now freezes native players at preparation, requires all authenticated connected seat votes before a fresh deadline, fails closed on refusal/timeout, and uses the same exact scoped host decoder's settled frame plus fresh distributed Play for resume; the earlier M2 failed target/room evidence is retained. Real three-player seek-with-resume and Back/retirement assertions verify this without repeating Ready or Play. M3's non-media protocol-only fixture now uses the same explicit deterministic decoder as M2; independent genuine native media tests remain mandatory. None of these repairs is a passed claim until the next exact full gates finish.


## Final M40A audit reconciliation — 25 December 2026

The final **tested code source** was
`1e460d609ba2f4303229342974cc65087add91ba`. The exact tree was clean before
and after all checks; final documentation is a receipt-only update, not a
different implementation. Every native test binary used in the final matrix
was a byte-compared APFS clone of the exact Cargo output, with SHA-256 recorded.
No new remote browser, service, installed application, Windows artifact,
owner main, source push or release channel was changed.

The intermediate negative and recovered receipts above remain historical.
In particular the e0f8cfc broad run and 4882dc6 actual history failure were
not counted as green; the following exact final results supersede earlier
pending labels.

| Additional finding | Classification and closure |
|---|---|
| F16 Seek+resume (and all-member seek admission) | Confirmed material native correctness defect, fixed. The M2 real protocol red showed live guest position not confirmable while the decoder continued to play during seek. Canonical pause at preparation, all connected authenticated ballots, renewed post-quorum deadline, operation/source/owner-scoped target settlement and fresh Play; rejected/expired/superseded seek remains paused. Actual automatic seek from Playing with three real native decoders tested for each of two movies (1.798s, 1.788s, actual P95 0ms, max 200ms); no repeated manual Ready or Play. Explicit Back during both seeks leaves no late resume. Existing protocol A–W and starvation gates all pass. |
| F17 Native preflight and concurrent Pause mutex cycle | Confirmed material lock-order defect, fixed. Exact intermediate repeated third guest failed preparation while host Pause held the room waiting on the decoder that depended on range transfer acquiring the room. The owned preflight is already paused; no redundant blocking Pause/readback is issued during it. Controlled held-decoder regression passed and both final actual late joins (2.907s, 3.062s) succeeded with genuine decoded native readiness. Other existing narrow synchronous adapter/FFI boundaries are not falsely represented as zero-cost; measured local responsiveness and physical limits remain separate. |
| F18 Continue Watching after Back/seek cancellation | Confirmed durable history correctness defect, fixed. The 4882dc6 scenario completed both real films' playback/reconnect/teardown but failed fresh-runtime history: prior actual viewing was dropped once Back changed the room to Lobby. The repair records only current-room/exact-source/weak-decoder-owned real frame observations during committed native playback (or that previously observed source's genuinely settled pause). Preview, tentative target, different room/source/decoder, terminal frame are excluded; actual EOF/full retirement clear the observation. No projected target or another owner's record is adopted. Controlled negatives passed. Both exact local resumable film identities survive a fresh runtime: film one saved 726800ms vs observed 726800ms; film two saved 726800ms vs observed 727000ms. Neither saved the cancelled 960000ms proposal. |

**Final disposition of all findings:** F01–F06 and F12–F18 are confirmed,
repaired and locally verified (13); F07 active-cache eviction and F08 stale
join allegations were disproven for the traced protected paths (2, with
physical limits explicit). F09 release engineering remains outside M40A
and requires M40B (1 confirmed outstanding packaging-specific finding).
F10 original unrestricted Web Cinema/actual subscription-provider in-app
playback is an accepted limitation/blocked by demonstrated isolation and
provider constraints (1). F11 physical, packaged, WAN and endurance acceptance
is externally unverified (1). There is no current confirmed unresolved high
or critical finding in the locally supported tested product scope. This does
not turn an unverified or explicitly unsupported capability into a supported
one, nor claim security completeness.

### Exact gate and performance receipts

- All 27 offline native targets compiled; ordinary native/regression matrix
  **1,663 passed, 0 failed** (1,529 native unit; 29 M2; 10 M3 closure; actual
  decoder/audio/EOF/episode/rendition/native-surface/range/SW rendering,
  11 real two-person acceptance, authenticated three-runtime schedule and
  provider selection among the other tests). 22 declared ignored, six
  explicitly filtered entries were not counted as passes in ordinary
  matrix. The visible/live/unsafe legacy browser tests and physical Tailnet
  probes remain unexecuted; Windows-specific binary has zero applicable
  tests on this Mac.
- 12 independent selectively executed rechecks and measurement/soak cases
  passed (duplicate focused checks are not represented as unique tests);
  3 additional explicit safe direct/snapshot measurements passed, for
  **15 separately executed passed cases**. These execute the seven applicable
  previously ignored test entries. 15 browser/live entries remain ignored.
  No hosted CI was run.
- Native strict Clippy all targets/all features, `-D warnings`: PASS (4m31s).
  Native doc-test command PASS, explicitly zero doctests. Frontend:
  **939/939 across 89 files**, ESLint zero warnings, strict TypeScript/Vite
  build and exact production inventory/check: 638 rows, 134 reachable modules,
  189 registered handlers, zero missing bare IPC. JS bundle 778239/778240 B
  and CSS 163667/163840 B. The earlier compiled headless route/link/provider/
  call/visual and countdown checks are on identical unchanged frontend source
  and stable hashed output names: 38 compiled screens + 16 link paths,
  18 pasted links, 50 provider workflows, synthetic RTP/mode and privacy teardown cases,
  304 visual cases, confirmed-vs-proposed ReadyCheck in both themes. Final
  exact full frontend rebuild/test repeated; no budget raised or chunk warning
  concealed.
- Actual three-player feature scenario: 116.26s headless test, two
  different 4500s silent H.264 feature timelines, sampled distinct positions.
  16 distinct 20-sample actual decoder intervals, **each P95 and maximum ≤
  200ms** against existing 250ms P95/700ms severe-maximum thresholds. Each
  decoder genuinely advanced. Both confirmed initial 3s countdowns had actual
  Start→commit 3.107s/3.057s and same prepared decoder adopted without reopen.
  Eight regular seek recoveries 1.013–1.180s; two automatic seeks
  1.798s/1.788s; late join 2.907s/3.062s; reconnect 1.399s/1.614s;
  full scoped resource retirement 5ms/3ms. Both histories genuinely survived
  fresh runtime. Independently timed UI projection spreads up to 600ms are
  reported apart from actual movie drift. The invalid native file and invalid
  attached preview were refused; real manual episode cancellation, retry,
  native view adoption and actual automatic EOF again passed (~14.8s).
- Controlled equal-size debug binary baseline archived by M39 (no packed
  app claim): initial actual native frame after 352ms at 22% one-core CPU,
  peak82MB; final 335ms at 15%, peak81MB and 30fps, zero steady drops. Baseline
  paused .74% CPU, 77.2→78.1MiB RSS; final .19%, 76.4→76.5MiB. The prior
  raw Cargo-directory resource scan false cold result remains recorded, not
  hidden. New comparison is an equivalent location/fixture measurement,
  not a deterministic packaged startup claim.
- 1080p controlled quiet native gate: 900ms first frame, 52% of one core,
  132MB peak, real 30fps steady, zero steady frame drops. 60-second native
  soak: 323ms first frame, 19% of one core, peak81MB, steady 29.9fps, zero
  steady drops (one loop restart transparently recorded; drop ratio not
  asserted on the restart). 60-second actual sparse range soak: 476 requests,
  15,597,568B, fixed 12 file descriptors, 6,295,552B sparse allocation and
  RSS plateau 28,459,008B after early catchup. This is bounded local soak,
  not overnight/feature-length playback. Exact real QUIC local 1/4/16MiB
  measured 410/523/628Mbps, reconnect handshake p50/max 3/3ms; local RTT
  median/max 268/1079µs idle, 16122/50022µs with overlapping transfers.
  No WAN/relay extrapolation.
- Exact explicit guarded progressive 45s silent 8.09Mbps fixture:
  2.055s probe→first frame, six actual seek completions 0.862–1.267s,
  32s sustained 960 actual rendered updates, no buffering entry, 1 decoder
  drop, 64 requests over 1 socket, zero range subprocesses, peak99.0MB,
  8.518 self CPU seconds. Identical 24×1MiB localhost comparison
  (native vs legacy curl) two alternating rounds: 368/464ms vs 943/846ms,
  1 vs 24 sockets and 0 vs 24 subprocesses each, identical bytes; average
  53.5% less wall time, 87.8% less combined CPU. No protected recordings or
  provider credentials used. Bounded clear HLS's parser, guarded transport,
  exact object/index, cancellation, real native cross-fragment decode/seek
  tests all passed in exact native unit matrix.
- Runtime cold/warm init+SQLite 16.95/1.30ms, 8-repeat median
  create/join/release 1.09/9.83/310.16ms, all scoped sockets released.
  Context profile 2000 old full-snapshot vs new coherent read:
  185249/2386µs. Snapshot probe 16 recent signals, 21,021B, vs capped
  256 signals, 86,636B even at 480 historical inputs. Existing payload,
  resource and privacy bounds retained; physical call/coexistence and
  real long sessions remain distinct.

### Verdicts and acceptance boundary

| Area | Verdict |
|---|---|
| Native local playback, synchronisation, episode/source ownership | **GO locally** for the exact tested scope. Physical hardware/full real-duration/WAN and packaged tests remain unverified. |
| Direct progressive MP4/WebM and approved finite clear HTTPS fMP4 HLS | **GO locally** for guarded compatible authorized sources only. No arbitrary live, encrypted, DRM, unknown playlist or unsupported codec claim. |
| Eligible YouTube official route | **GO local controlled route/bridge and readiness contracts**, actual official live content/managed-browser fallback on a device still unverified. |
| Original unrestricted Web Cinema | **HOLD / not supported**; prior forbidden network contacts are retained evidence. Only truthful explicit manual/external alternative; no arbitrary remote embedding. |
| Connected provider accounts, discovery and region/content identity | **GO locally** for truthful capability/status/access separation; actual protected subscription content/account login unverified and not advertised native. |
| Mac | **GO local ARM64 engineering**. Final package, first launch and physical native permissions/window/compositor not yet certified; M40B separate. |
| Windows | **HOLD external**; current task has no native Windows execution or artifact update. |
| Phone controller | **GO local authenticated permission/revocation/room scope gates**; actual paired phone/WAN and native OS permission behavior unverified. |
| Security | **GO for tested scoped room/phone/source/relay/cache boundaries**, no absolute claim. Unrestricted remote browser isolation remains failed and disabled; release signing/publication is distinct M40B. |
| Overall private beta | **GO for locally supported M40A engineering**, subject to root review and next sequential release-engineering prompt; actual distribution/friend beta or wider release remains **HOLD** until required package/physical evidence. |

No M40B starts as part of this report. Explicitly external tests required
for real acceptance: actual two-or-three-device authenticated private
network and relay/limited bandwidth, very long movie playback and OS sleep/
wake, camera/microphone device unplug and permission UI, actual native
fullscreen/minimize/resize, platform-specific packaged first launch/update
and signed Windows release, approved official live provider route. No user
hardware/real account/network restrictions were bypassed.
