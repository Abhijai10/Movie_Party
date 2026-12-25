# M41B: Phone remote authority, ordering, and honest command receipts

Dated 2026-12-25 IST. Baseline M41A **19ce91cee24c890854f5563924884fc03951d474** (docs-only), resulting candidate on local isolated `hardening/movie-party-m41`. The owner checkout and owner GitHub main remain `0b64bc53e5ebd538f54f30114944449def0a434d`; pre-existing untracked public PEM untouched. Installed 0.9.13 unchanged. No push, hosted CI, new package, signing, distribution, Windows work or visible window.

## A01–06 / revised M41B clause reconciliation

| Finding / prompt clause | Actual change and evidence | Disposition |
| --- | --- | --- |
| 01 / 1: actual wire and one control policy | The Rust projector emits version 2, normalized bounded state, actual current adapter capability, room active/role and enumerated permitted actions. The shipped JS has one normalized render/dispatch gate, refuses invalid/unknown/legacy states, and hides/disables inactive transport before projection. Playing shows Pause, not Play. The local host and guest authorization are rechecked at effect; guest default-deny if authenticated host grant/source is unavailable. Actual projector cases include HOME, CREATED, Lobby, Ready, Playing, Paused, Seeking, Buffering, Reconnecting, Ended, Error, unknown-player, manual, missing-source and host-only guest, plus actual headless native and actual peer-grant cases. | Locally verified; physical phones pending. |
| 04 / 2: order and instance | Random opaque instance is retired on listener/runtime restart. Projection has locked monotonic revision and elapsed-time authority, independent of wall-clock ordering. Actual source and canonical role/grant are included in the tap scope. Browser sequence rejects older equal-wall poll, rollback and old-instance results; a legitimately restarted desktop recovers without reviving retired instance. | Locally verified; physical restart/reconnect pending. |
| 02 / 3: immutable intended scope and exact admission | Every operation ID, action, payload and relevant scope is captured at tap, not dispatch. Source digest, room generation, role, listener instance, grant epoch and monotonic issue time are bound at server-side validation and immediately before effects. The private opaque source is tied to the canonical ballot, source identity and adapter authority; old page mutations and unbound v1 requests are refused. Distinct Watchlist commands remain desktop-global. Queued/in-flight stale work cannot overwrite new owner UI. Actual HTTP test discards receipt for one accepted effect, retries exact original, refuses delayed first arrival after room swap, checks zero wrong-room effects in A and B, retains global action and denies reuse with distinct payload. Same-room source replacement, expired grant, changed role, retirement also fail closed. | Locally verified. |
| 03 / 4: receipt, retries, honest outcome | Valid typed response must match protocol, action, request ID and exact scope. Truncated/malformed/mismatched 2xx cannot claim success. Timeout-after-commit/lost ack reconciles same bounded ID and target; draft cannot clear on refusal/uncertainty or on delayed old reply. Bounded five-minute completed-receipt cache does not evict still-admissible IDs merely to accept more work; payload is digested, not retained plaintext. Actual phone transport marks same-thread canonical operation admission or guest intent, never infers success from old generic snapshot error. A new genuine canonical refusal produces no receipt or dedup entry. Guest admission is queued-for-host; playback remains authoritative coordinator commit. Authenticated in-band ControlResponse reconciles exact client, room, source, pending ID and grant even when the separate event is lost; duplicate/late/replaced/timeout responses cannot commit playback or clear a successor. | Locally verified; actual WAN/physical process recovery pending. |
| 05 / 4: ordering, drafts and scroll privacy | Rapid Pause queued behind Chat retains captured action and exact destination; stale queues detach, old response cannot change a successor's busy state or draft revision (including identical text typed again). Forget/revoke/expiry/replacement erases sensitive rendered state and local pending work, ordinary ambiguous failure retains draft; unchanged polling while reading earlier chat does not force scroll. | Locally verified. |
| 06 / 5: safe diagnostic/pairing lifecycle | Stable bounded phone-safe messages replace raw desktop/network/storage diagnostics and unknown action echoes. Synthetic Mac path, Windows drive, UNC, private query and credential-shaped canaries do not enter serialized responses; absence of real protected inputs explicitly retained. Pairing is one-code/one-device, wrong-code and device limit enforced, server stop/restart rotates instance, existing paired grant rows retained, old scopes refused/new code/reload/re-pair/revoke one while other stays independent. Private bind and origin guards remain; no public proxy, no entitlement or network policy change. | Locally verified on owned loopback and synthetic fixtures; real tailnet/physical not certified. |

## Additional supported authority issue uncovered and repaired

The already-open native adapter can have contract lifecycle Idle even while the actual player is valid. B therefore projects the actual installed adapter capability, snapshot and canonical room state, with real offscreen libmpv evidence; it does not assume that synthetic Idle→Playing is admissible.

Existing peer protocol 1.0 negotiated AuthAccept/HeartbeatAck now carries an additive optional authentic host control stamp (monotonic epoch, grant bit). The exact additive request stamp and canonical current source are validated by actual host operation admission. Original peers missing these fields default to denied shared guest control, never acquire new authority. Host-operated room and normal authorized playback remain intact. Real physical mixed versions 0.9.11/12/13 versus this development candidate not certified; older phone page mutations receive refusal and must reload existing private page (no fresh pairing required if saved grant remains valid).

An observed order/race defect in native admission was also repaired: unrelated earlier snapshot.error cannot turn admitted Pause into failure; actual new refusal can't yield success receipt. Guest's asynchronous command pending cannot remain stuck because a separate terminal event was lost: exact authenticated in-band reply retires same pending intent, with no local timeline authority. No duplicated player, browser, media extraction or service.

## Exact tests and clocks

- Fresh production Rust projector case files have the same 21 case names as the generated checked-in fixture: 15 synthetic lifecycle/capability projections driven through real local phone HTTP, 3 real offscreen native decoder states, and 3 real authenticated QUIC guest grant states. Production JS contract test consumes all fresh projector files, not a parallel mock-only implementation. Dynamic scope IDs/times are intentionally not compared byte-for-byte across executions.
- Actual local host/guest test includes old missing peer fields default deny, grant/revoke/regrant, stale grant, current same-room source replacement refusal, fresh valid request and phone HTTP with separate guest event listener withdrawn. In-band matching terminal acceptance retires pending intent; no local canonical playback change. Separate pending successor/late/wrong source/unconfirmed tests prove no stale clear or new error on successor.
- Captured actual phone wire data consists only of synthetic owned fixture state (no real accounts, invites, access tokens or user data). The immutable tracked generated fixture SHA256 `ef58b8584788e3a292bb7d614e892021273651bed829096879252e8cc13f864f`.
- Original unchanged scoped and broad gates still run. Native application tests execute serially on pinned Rust 1.98.0 + SDK27.2 + offline Cargo cache; FE uses pinned installed local Node26.7.0 dependency binaries. Managed Chromium is isolated T7 headless, with denied external-shaped and non-fixture loopback requests. No installed browser profile, GUI or provider service touched.
- Exact phone HTTP asset test compares actual compiled-in index.html/styles.css/app.js to source. Separate export script creates a private development directory below ignored target; checksums and byte equality for those files and phone guide checked. This is not an operational release or public service.
- Code changes kept desktop bundle unchanged at one-byte JS headroom (778239/778240); no cap relaxation.
- Full source crosswalk 638 controls /134 reachable modules /189 native IPC /0 missing. M40A durable grants/thread-scoped room guard preserved and tested.

## Explicit gate exclusions and open independent work

Historical A native rendition intermittent real red remains **OPEN for D**; B makes no claim it resolved dimension measurement under contention. A follow-up watchlist frame/count limit remains G. M41C and all later original/addendum prompts are not begun. The old remote-browser isolation HOLD and actual provider/account DRM limitations remain. Do not treat authorized local native, clear HTTPS/MP4/WebM/HLS, official allowed embed or YouTube paths as universal provider support.

Physical Safari/Chrome (and old/mobile cached page after upgrade), actual Tailscale/CGNAT reachability/vendor authentication, real separate network reconnect/sleep/wake, Windows runtime/packaged installation and personalized provider sessions are NOT RUN. The original live tailnet dependency tests are not appropriate here, and no test exclusion is represented as pass. During an earlier M2 attempt two conditional environment tests were inadvertently included; captured redacted runner log lists only `ok`, with no stdout establishing actual self-join/branch. No further live detection or probing allowed; both cases and discovered analogous unit/probe names explicitly excluded from final safe suite. Distinguish 22 declared test ignores and non-applicable Windows from named filters.

## Final exact frozen code results

Native workspace **1,674 passed / 0 failed / 22 declared ignored / 6 filtered-out actual-tailnet-dependent tests**, 30 result groups, 1,427.24s (23m47s); scoped actual phone 54/54 and safe M2 29/29 are separately rerun subsets, not additive. Explicit filter strings: `real_tailscale_party_binds_cgnat_and_guest_joins`, `dev_loopback_mode_selects_correct_bind_addr` (two matches), `detect_status_works_without_terminal_environment`, `verify_peer_connection_reports_cleanly_without_terminal_env`, `tailnet_identity_matches_the_real_cli_output`. Windows-specific actual native suite executed zero tests on Mac; not a Windows pass. Real rendition switch test passed on this run (51.55s), which does not disprove the historical intermittent red assigned D.

Frontend **92/92 files, 961/961 tests**, fresh generated projector consumed. Strict lint / TS / Vite, Rustfmt, all-target all-feature Clippy -D warnings, production index before and after, 304/304 actual managed local headless visual cases, packaged phone asset/export checks pass. Visual evidence: 76 screen/theme/size PNGs plus matrix.json; 304 cases total, not number of screenshots. Asset budget JS 778239/778240 bytes, CSS 163667/163840, largest measured non-code asset 40404/131072. No cap changed.

Frozen tracked binary-patch SHA256: `0104db91010a9a697ae68d4acacbda837f788d6966bd3e3934fd881a99586768`. Fixture independently hashed as above. All gates run before this report was added. User's owner source and installed Mac app not changed.

| Gate | Exit | Seconds | Exact raw log SHA256 |
| --- | ---: | ---: | --- |
| native-rustfmt (b-native-final) | 0 | 1.05 | `7b2200bc9f62446f27b10b9138261aa12ce5c4d763244e97292b1486d88e91c7` |
| native-phone-and-wire (b-native-final) | 0 | 278.64 | `daa6563710ba169df10ada1ae535ba5c4b5d2144073ea13467f96f0478d3c943` |
| native-workspace-clippy (b-native-final) | 0 | 224.43 | `d1d382113eb0d49824a274a8f27c29a7cd8e0faeefe1f198bdf7b8a8cd3fce78` |
| native-m2-safe (b-native-final) | 0 | 129.41 | `db85ce212721eb2e2b16abc457727a0973e4a6aa73a2d7d5ec8fe11934b87d9a` |
| native-full-safe-workspace (b-native-final) | 0 | 1427.24 | `a50541132357d3701a94b14b24e1f1c80b6524b0804fa1788b0d71c8ed533018` |
| production-control-index-check-before (b-fe-exact) | 0 | 0.73 | `a66d10a824c9bb3f9b4af5f22e383de421efa36bd55f0ed02a58bee284784481` |
| frontend-lint-native-tools (b-fe-exact) | 0 | 10.74 | `47230e187e241eaaf65f3e845c0c1b0cac92c225e1a82f4c80cd409b1fcde698` |
| frontend-vitest-native-tools (b-fe-exact) | 0 | 19.12 | `6857194f2c36ca7f8016471b604b70d0fe250536a620d8b6f138552987c03f10` |
| frontend-build-native-tools (b-fe-exact) | 0 | 8.38 | `1581e0b4c500bafad786e39f80ea85dede9ed1d6868ef13d21fc18215826ecb1` |
| production-control-index-check (b-fe-exact) | 0 | 0.72 | `a66d10a824c9bb3f9b4af5f22e383de421efa36bd55f0ed02a58bee284784481` |
| phone-web-asset-export-and-verify (b-fe-exact) | 0 | 0.15 | `364ff3f7f81de05999afd4c575d0b6a2abf65c86609f92fd56684ae52644ff7e` |
| managed-local-headless-visual (b-fe-exact) | 1 | 0.14 | `306b82fabaf1f754fe1a039c551187a27e4fb3d84ae9cf51944a7ba3ec412094` |
| managed-local-headless-visual (b-visual-exact-2) | 0 | 65.99 | `83e389a63df646ea7346e34fc2ec72ac49de3d1684357486705948042d462670` |

Initial visual failure was the existing harness's strict T7 temporary-profile location check (no browser launch); corrected setup only, second invocation used a unique ignored `target/tmp` directory and passed. This was not a product failure or a relaxed security condition.

Fresh captured projector files (all real authorized local fixtures):
- actual-projected-wire.guest.json: 5476 bytes, 3 cases, SHA256 `393d8195b965f051cde351ee4367c71c8b28d0afd47613e9ab41a676607d9ea3`
- actual-projected-wire.json: 25082 bytes, 15 cases, SHA256 `d6e07f933199e61934f91c2214d736f651b3024f6a00e1534e78e82b128eb253`
- actual-projected-wire.native.json: 5218 bytes, 3 cases, SHA256 `a4ccfe2f97881f95b582d37ae2b131c14b3f356efd14ef04205376b492316708`

## Intermediate negative controls and receipts (retained)

- First compile check passed, 244.53s. Earlier formatter invocation used wrong Rust edition and was corrected without broad formatting changes.
- First native phone verification 48/50: both expected Ready/guest active controls missing; synthetic fixture state intentionally could not invent an active transport. Investigation included **actual already-open headless native adapter**, which exposed why a contract Idle alone must not block valid play/pause. Corrected fixture transitions and actual native capability gating; then 52/52 twice; frozen final 54/54. Historical failed run is retained.
- Initial focused JS 35/35 observed directly; next focused 37/37. Strict ESLint 12 unsafe test-only any diagnostics; typed fixture tap decoder fixed, final clean. First broad frontend 960/961: stale generated source index due invocation order; regeneration + independent checking before and after full exact run, 961/961. No acceptance weakened.
- Earlier Clippy runner lacked explicit rustup selection in sterile HOME and exited before analysis; final pinned existing toolchain, no global setting change, strict all targets/features PASS.
- Early M2 check 31/31 included two environment-dependent conditional tests unintentionally. The captured redacted log only lists `ok`; it does not prove actual self-join/real tailnet branch. They and analogous environment probes are excluded from final, not counted as live certification. Final safe M2 29/29, full native 6 named-match exclusions.
- b-first/native-check-tests: exit 0, 244.53s, log SHA256 `0ba9f04c20c92335dde0f2713c457c089305f7db6a89aec1a530828476d41886`.
- b-js-second/frontend-phone-focused: exit 0, 1.05s, log SHA256 `bd1a252ff2e46f742148272135bc1a3ee74546d2a15813cfa2e50a782f127b70`.
- b-js-second/frontend-lint-native-tools: exit 1, 11.46s, log SHA256 `4a9f3871cc2bfe0e0ed3ae638ac2902ebe7bb1c25bc7bde21fb9e6f7edaf21b4`.
- b-native-1/native-phone-and-wire: exit 101, 107.39s, log SHA256 `defebdaa7c693460328708797a18126e6aa8742851b99241cec558beb5c069de`.
- b-native-2/native-phone-and-wire: exit 0, 245.16s, log SHA256 `1e903aa6ebe209e2697eb0b06d1e770d8c19172d317f7ebc0e2d6eb4bb4760fd`.
- b-native-3/native-phone-and-wire: exit 0, 103.05s, log SHA256 `eaeb364b6cea73d87ff0d498653dd43103c34ff3c4f884fb78f9f7799b53a394`.
- b-native-3/native-workspace-clippy: exit 1, 0.14s, log SHA256 `574b3f030c98be671b505cde60a485b86de56c044e9109d9a689fadec6450338`.
- b-native-3/native-m2-shared-controls: exit 0, 134.64s, log SHA256 `8e9f5decc6e8fdf5b64c4e14bd271217ef8cfab2c8431ac9baeed836f7609372`.
- b-fe-final/frontend-lint-native-tools: exit 0, 10.57s, log SHA256 `47230e187e241eaaf65f3e845c0c1b0cac92c225e1a82f4c80cd409b1fcde698`.
- b-fe-final/frontend-vitest-native-tools: exit 1, 18.44s, log SHA256 `cbceefbf0330f692401308404dea81d8bf527c95b728c1436f19c22443d71c2b`.
- b-fe-final/frontend-build-native-tools: exit 0, 7.63s, log SHA256 `4b35d8a5a789bed7f86c52560d273421da09197b7edd2cbf32399cd845eb7cc6`.
- b-fe-final/production-control-index-generate: exit 0, 0.59s, log SHA256 `054cf4a514e70562cea89cca39df9d7bf7ba9018b7daa92813a96e4a01978a69`.
- b-fe-final/production-control-index-check: exit 0, 0.58s, log SHA256 `a66d10a824c9bb3f9b4af5f22e383de421efa36bd55f0ed02a58bee284784481`.

## Physical acceptance checklist (owner-operated, not claimed executed)

Use only two authorized test phones with deliberately synthetic chat and a user-owned permitted fixture, current private desktop remote address and existing authorized tailnet. On actual Safari and Chrome: pair each one via separate current single-use code; stale tab reload with old saved grant; verify HOME/no-room, native Ready/Play/Pause/seek (host and explicitly authorized compatible guest), deny unsupported/manual/end, grant/revoke/regrant. Queue Pause behind Chat, switch room/source before old tap sends, simulate short network interruption and retry same old intent; verify no wrong-room operation, no duplicate chat, preserved newest draft/scroll, fresh state after listener restart. Revoke one phone while other remains connected; verify retired phone clears sensitive UI and cannot command, accepted phone remains valid. Do not use protected media, actual provider accounts or expose listener outside authorized tailnet. Record phone OS/browser/version, source/room/role, explicit expected/actual, and sanitized receipt details only. No wider/public release acceptance absent remaining milestones and physical verification.

**Local engineering B exit met; parent review required before C. Not an overall release GO.**
