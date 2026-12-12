# Movie Party — Central Issue & Security Register

Created 2026-12-09 by batch M0A on `integration/m0a-baseline`. Every known bug,
security finding, product decision and physical-validation gap lives here with a
stable id. Historical ids (`AUD-n` from the 2026-10-28 audit, `ADV-n` from the
post-remediation adversarial audit, `F-n` from the RC reconciliation) are kept
in the Origin column so old reports stay searchable.

**Rules**

- Severity: **Critical** (exploitable or data-loss) / **High** (core promise
  broken) / **Medium** (wrong behaviour with workaround) / **Low** (hygiene).
- Status: OPEN · OPEN-PRODUCT-DECISION (owner must choose) · BLOCKED (needs an
  external resource) · FIXED (evidence named).
- Nothing is closed without naming the acceptance test that proves it.
- Physical gaps are mirrored in `PHYSICAL_VALIDATION_MATRIX.md`.

The M16B security audit's threat model and residual-risk register live in
`docs/security/M16B_THREAT_MODEL.md`; findings from it are MP-072–MP-076 below.

## Open — engineering work

| ID | Sev | Component | Milestone | Issue | Evidence / origin | Acceptance test | Status |
|---|---|---|---|---|---|---|---|
| MP-001 | High | Compositor / sync | M2 | Drift-correction fallback relies on the sync coordinator's ready flag, not per-device confirmation; uncalibrated guests can be silently corrected. Coordinator still answers with `Default` on fallback paths. | ADV-01; `sync/consensus.rs` | `uncalibrated_guest_gets_no_drift_correction` (red before fix); then a two-device run shows no drift correction on the uncalibrated side | FIXED in code (2026-10-28); **two-device proof outstanding** |
| MP-002 | High | Compositor / sync | M2 | A cold-started guest with a valid cached config could apply drift correction before calibration — fixed by refusing correction until the guest's own observation exists. | ADV-02 | `cold_start_cannot_inherit_calibration` | FIXED in code; two-device proof outstanding |
| MP-003 | Medium | Range server | M1 | Bound memory/read path for HTTP range streaming (per-connection cap + deadline ceiling); previously unbounded buffers and read timeouts could pin memory. | AUD-03/11/12/13; `media/stream` | `real_range_server_playback_test` + bounded-buffer property tests | FIXED (automated); long-session memory profile unmeasured |
| MP-004 | Medium | Sync / resilience | M2 | Cache-write retry used naive retry; now exponential backoff with cap. Retry storms under flaky tailnet links are untested physically. | AUD-10 | backoff unit tests | FIXED (automated); physical flaky-network run outstanding |
| MP-005 | Medium | Companion host | M2 | Companion protocol v2 + signed handshake + strict frame gating shipped 2026-10-28; the *browser side* of the version bump (extension↔host mismatch UX) is only automated-tested. | remediation 6/6b/8; `extension/protocol.test.js` | protocol version-skew test + a manual pairing on real Chrome | FIXED (automated); physical pairing outstanding |
| MP-006 | Low | Docs | M0 | `BATCH8_FRIENDSHIP_REPORT.md` contains an absolute `file:///Volumes/T7 Shield/...` link; not portable. | link check 2026-12-09 (1 broken of 8); re-confirmed by M0B adversarial re-audit (grep over root + `docs/`) | repo link check passes | FIXED (M17) — the link is repository-relative (`src-tauri/src/lib.rs`) |
| MP-007 | Low | Tooling | M0 | `prettier --check .` fails on 81 files (42 TS/TSX) including 3 uncommitted frontend files. Fails at HEAD too; no workflow enforces formatting. | prettier run 2026-12-09; **M0B re-run: drift grew to 85 files** (now includes new tracking/report docs) | `npx prettier --check .` exit 0 | OPEN |
| MP-049 | Medium | Reconnect | M2 | TOCTOU in `spawn_reconnect_worker`: the idle check (`reconnect_task` finished) ran under lock, but the new handle was stored in a **separate** lock; two concurrent callers could both pass the check and spawn duplicate workers. | M0B adversarial re-audit — code inspection | single-lock check-and-store; 16 threads through a barrier start exactly one worker | FIXED (M11A) |
| MP-056 | Medium | Release gate | `cargo fmt --check` and `cargo clippy --all-targets --all-features -- -D warnings` on the CI-pinned Rust 1.98.0 both failed (drifted formatting in `continue_watching`, `watchlist`; `unnecessary_sort_by`; `manual_range_contains`). CI could not go green. | M11A independent audit | `cargo +1.98.0 fmt --check` and `cargo +1.98.0 clippy --all-targets --all-features -- -D warnings` exit 0 | FIXED (M11A) |
| MP-057 | Medium | Test infrastructure | `m2_integration` and `m3_closure` asserted lower-case `"Guest"` after the snapshot boundary switched to `HOST`/`GUEST` (M5B). 15 `m2_integration` tests timed out or failed on a connected guest that was in fact connected; the two-process evidence suite was red. | M11A independent audit | expectations pinned to `GUEST`; m2 28/28, m3_closure 7/7 | FIXED (M11A) |
| MP-059 | Medium | YouTube embed | The loopback IFrame-API asset server dropped requests that had not already arrived: the listener is non-blocking and macOS copies `O_NONBLOCK` onto accepted sockets, so `serve()` returned on `WouldBlock` and served nothing. This is what made the embed capability test flaky, and in the app it could leave the YouTube wrapper blank. | M11A re-run — the earlier 921/921 claim was not reproducible | accepted sockets cleared back to blocking; `a_request_that_arrives_late` fails with `response was ""` without the fix and passes with it | FIXED (M11A) |
| MP-050 | Medium | QUIC host | M1A | The QUIC accept loop spawned an unbounded task per incoming connection with no authentication deadline: a tailnet peer could open many TLS-complete-but-unauthenticated connections and hold each open indefinitely (quinn's default sets no idle timeout), exhausting connections/tasks. No room data leaked (event forwarding is auth-gated); this is a resource-exhaustion and DoS surface only. | M1A adversarial re-audit of `network/quic.rs` against master-instruction item 8 | `refuses_connections_beyond_the_concurrency_cap` and `closes_unauthenticated_connection_after_auth_deadline` in `network/quic.rs` | FIXED (automated) — accept loop refuses beyond `MAX_CONCURRENT_CONNECTIONS` (8) and a watchdog closes any connection not authenticated within `AUTH_DEADLINE` (10 s) with application code `0x4D50` |
| MP-051 | High | Supply chain | M1B | Fresh `cargo audit` (advisory DB of 2026-12-09) found 8 advisories in the runtime tree: `serde_json 1.0.151` ×3 (untrusted-input stack exhaustion — directly reachable from QUIC/companion JSON), `url 2.5.8` (origin panic — reachable from URL validation), `quinn-udp 0.5.15` (busy-loop DoS), `libsqlite3-sys 0.28.0` (bundled SQLite CVE), `cookie 0.18.2`, `curve25519-dalek 4.1.3` (AVX-512 backend arithmetic bug). | `cargo audit` run with a writable `CARGO_HOME` (the sandbox blocks `~/.cargo`); log at `/tmp/cargo-audit.txt` of that run | re-run `cargo audit`: 1 vulnerability left (`curve25519-dalek`), see MP-051a | FIXED (6 of 7 crates) — `serde_json 1.0.157`, `url 2.5.9`, `quinn-udp 0.5.16`, `cookie 0.18.3`, `rusqlite 0.43`/`libsqlite3-sys 0.40` (u64 cache-size columns converted at the SQL boundary); full suite green |
| MP-051a | Low | Supply chain | M9 | `curve25519-dalek 4.1.3` (RUSTSEC-2026-0620) has no 4.x fix; the fixed line is 5.1.0, which `ed25519-dalek 2.2` does not accept (`^4`). The advisory affects the AVX-512 backend, which is not built for aarch64 macOS or x86_64 without `-C target-feature=+avx512*`. | `cargo audit` residual output; ed25519-dalek 2.2 manifest requires `curve25519-dalek ^4.1` | `cargo audit --file Cargo.lock` reports no vulnerabilities | FIXED (M16B) — `ed25519-dalek 3.0.0` upgraded, which pulls `curve25519-dalek 5.1.0`; the identity module compiles unchanged, clippy clean, full suite green |
| MP-052 | Low | Supply chain | M1B | `gitleaks detect`: 15 hits, all in two AI-session transcript markdown files (`deepseek usage finished mid session.md`, `issues analysis.md`) removed from the working tree in `2838bc0` but still in history (`f3e9a8c`). Content is debug output from a dev session, including a `movieparty://` invite link (room id + join secret) and API-key-shaped strings. No live credential is reused and rooms are ephemeral, but the material is public in the repository history. | `gitleaks detect --redact` report (files/line numbers only; values not printed) | history rewrite of those blobs, or accept with owner sign-off | OPEN (needs owner decision — history rewrite is not done unilaterally) |
| MP-053 | High | Media / range server | M2A | `parse_http_range` rejected HTTP suffix ranges (`bytes=-N`). Demuxers legitimately probe the tail of an MP4 whose `moov` index sits at the end of the file; the 416 made libmpv treat the transferred source as non-seekable, degrading seek and the final-chunk probe on the guest. The 416 response also omitted the `Content-Range: bytes */<size>` header RFC 9110 §14.4 requires for the client to recover. | M2A playback-path audit of `media/stream/mod.rs` against `real_range_server_playback_test` | `suffix_range_selects_the_last_n_bytes` and `rejects_unsatisfiable_suffix_ranges` in `media/stream/mod.rs` (fail pre-fix) | FIXED — suffix form supported (clamped to the representation), invalid forms still 416, 416 now carries `Content-Range` |
| MP-054 | Medium | Media / transfer | M2A | The guest's transfer worker trusted the host's per-chunk BLAKE3 hashes but never bound the reassembled bytes back to the manifest: a host whose file is replaced (same length) mid-transfer splices foreign bytes into the guest's cache, and playback silently shows a mixture of both files. | M2A transfer audit — no `full_hash`/`quick_fingerprint` verification anywhere on the guest side (grep of `app_runtime.rs`, `local_perfect.rs`) | `verifies_transferred_bytes_against_the_manifest_hashes`, `detects_a_host_file_replaced_during_transfer`, `defers_the_edge_check_until_the_edge_is_contiguous` in `media/transfer/mod.rs` (fail pre-fix) | FIXED — edge regions verified as they become contiguous; the whole file is hashed once via `verify_source_complete` after the last chunk, and a mismatch stops the transfer with `MP-MEDIA-005` |
| MP-055 | Low | Media / player | M2A | Subtitle and audio-track selection is not implemented as a user-facing control: `CinemaView.tsx` hardcodes `subtitlesActive={false}` and the `LocalPlayer` trait exposes no track API; embedded tracks follow mpv's default selection. Per-participant independence holds by construction (each device drives its own libmpv instance; volume and track state are never synced in playback commits). | M2A audit of `media/player/mod.rs`, `CinemaView.tsx` | a track-selection command in the player abstraction plus frontend wiring | FIXED (M16, completed M17A) — `LocalPlayer::tracks`/`set_properties`/`add_subtitle_file` with real libmpv implementations; `playback_tracks`/`select_playback_track`/`add_external_subtitle` IPC; the cinema TrackMenu has a "Load subtitle file…" control; `AppSnapshot.playerTracks` is the authoritative active-track state (cleared on leave/reset, pinned by `leaving_a_party_forgets_the_previous_movies_track_state`); the e2e adds a committed SRT and round-trips `sid` (see MP-077). VERIFIED WITH REAL SINGLE-MACHINE COMPONENTS; a two-device run with different subtitle languages per side and on-screen caption placement are still outstanding |

| MP-008 | Low | Supply chain | M9 | `pnpm audit`: 6 advisories, all dev-only (`brace-expansion` via transitive deps); job is `continue-on-error` by design. | F7; reconciliation report §8.2 | audit clean or each advisory triaged | FIXED (M16B) — `pnpm audit` and `pnpm audit --prod` both report "No known vulnerabilities found" on 2026-12-12 |
| MP-009 | Medium | Tests/tooling | M0 | Test-media generator writes 15 fps but the committed video fixture is 30 fps/90 frames — the generator cannot reproduce the fixture of record. Pinned by a property test; the *intent* (which is right) is still an open question. | ADV-07 | `fixture_properties` pins committed artifact | FIXED (M18) — the generator now writes 30 fps, and `fixture_properties::the_generator_declares_the_frame_rate_of_the_committed_fixture` compares the script's declared rate with the committed sample count and duration, so the two cannot drift again (verified red at 15 fps) |

| MP-060 | High | Packaging / companion | Browser companion was registered but could never work in an installed app: the host manifest named the GUI binary, which had no native-messaging stdin mode, only Chrome's manifest was written (the doc claimed both), and on Windows nothing wrote the `HKCU` registry keys a manifest needs. | M11B packaging audit of `app_runtime/companion.rs`, `companion-host/src/main.rs` | `only_a_browser_launch_enters_host_mode`, `the_registered_host_is_this_executable`, `installing_the_host_writes_one_manifest_per_browser`; companion suite 56 passed | FIXED (M11B) |
| MP-061 | High | Release gate | The app could not be bundled: `tauri` crate 2.11.5 against `@tauri-apps/api` and cli 2.13.0, which the bundler refuses as a major/minor mismatch — every tag release and RC build would have failed at build time. | first local `tauri build` of M11B | `npx tauri build` reaches the bundle stage; versions agree | FIXED — crate pinned to 2.13.0 (`cargo update -p tauri --precise 2.13.0`) |
| MP-062 | Medium | CI / release | Three workflows could publish an installer with no test run: `ci.yml` is dispatch-only, `release.yml` depended on version consistency alone, `build.yml` and `rc-build.yml` on nothing. | workflow review, M11B | shared `release-gates.yml` (lint, tests, build, rustfmt, clippy, lib tests) required by all three | FIXED (M11B) |
| MP-063 | Medium | Release integrity | No release signing key exists, so the `release-integrity` job fails by design until the owner generates a keypair; until then a release carries no verifiable manifest. | M11B design | `node scripts/release/manifest.mjs keygen`, commit `docs/release-public-key.pem`, add secret `RELEASE_SIGNING_KEY` | OPEN (owner action) |
| MP-064 | Medium | Licensing | No aggregated third-party licence/notice bundle for Rust crates and npm packages (Apache-2.0 NOTICE propagation); the LGPL runtime texts are shipped. | `docs/LICENCE_NOTICES.md` review | generated notice bundle shipped with the release | OPEN |
| MP-066 | Low | Licensing | TMDB's required attribution is in the README, not in the app UI. | M11B documentation review | attribution visible in the app | FIXED (M17) — the home wall and the watchlist search both carry "This product uses the TMDB API but is not endorsed or certified by TMDB"; pinned by three source-contract tests in `watchlistContracts.test.ts` |
| MP-067 | Medium | Media / player | M16 | Subtitle style was stored but never applied: `set_playback_subtitle_style` merged the style into the advanced-playback snapshot, `AdvancedPlayback` built the libmpv property list, and nothing handed that list to the live player — every change was acknowledged locally and the picture never changed. Found while wiring track selection in M16. | M16 production-chain trace of `playback/commands.rs` → `app_runtime.rs` → `media/player/mod.rs` | `set_playback_subtitle_style` applies the properties to the running player; `real_native_surface_e2e::bundled_libmpv_reports_and_switches_real_tracks_through_production_player` accepts `sub-scale` on the real bundled runtime and refuses an unknown property; `cinemaEndState.test.ts` pins the one-shot apply-on-first-PLAYING wiring | FIXED (M16) — `LocalPlayer::set_properties` implemented in `MpvBackend`, refusal mapped to `FAILURE_PLAYBACK`; VERIFIED WITH REAL SINGLE-MACHINE COMPONENTS |
| MP-068 | High | Scheduling | M3 | Schedule edit, media swap, preload change and delete exist as four IPC commands (`update_and_broadcast_schedule`, `update_schedule_media`, `update_schedule_preload`, `delete_schedule`) and one superseded create (`create_schedule`), but **no frontend caller**: a scheduled party can be created and listed, never edited or deleted. | M16A IPC audit of `src-tauri/src/lib.rs` (159 commands) against `src/**/*.ts(x)` | schedule screen edits a party and deletes one; the superseded `create_schedule` is either wired or removed | OPEN — assigned M21 |
| MP-069 | Medium | Group / party control | M4 | `remove_party_member` and `set_party_uplink_bps` are registered and implemented but have no frontend caller: a host cannot remove a guest or cap upload from the UI. | M16A IPC audit | host removes a guest and caps uplink from the party screen; two-device acceptance | OPEN — assigned M22 |
| MP-070 | High | Diagnostics | M16A | `AppMetadata` serialised as snake_case (`app_name`, `app_version`, `protocol_major`) while the frontend type and every settings row read camelCase, so Diagnostics rendered blank/undefined version and protocol values; the pure mapping test passed because it never touched the wire format. | M16A provenance work; `app_metadata` vs `AppMetadataInfo` | `metadata_serialises_the_camel_case_keys_the_frontend_reads` asserts the JSON keys; `settingsMetadata.test.ts` covers the Build row | FIXED (M16A) — `#[serde(rename_all = "camelCase")]` plus `gitSha` from `build.rs` |
| MP-071 | Medium | Media / encode | M15 | `media/transcode.rs` builds an `EncodeCommand` for `avconvert`, and nothing in production spawns it: no command, no runtime caller. The "hardware encode" path is a planner only. | M16A M15 verification; grep for `Command::new`/spawn outside tests | a transcode starts, reports progress and produces a file; or the planner is removed and the feature documented as unsupported | OPEN — assigned M22 |

## Open — product decisions (owner must choose)

| ID | Sev | Component | Milestone | Decision needed | Origin | Status |
|---|---|---|---|---|---|---|
| MP-010 | Low | media/shared_stream | M7 | `src-tauri/src/media/shared_stream.rs` is an orphaned module reachable by no caller — keep (future Provider Shared) or delete. | AUD-08 | OPEN-PRODUCT-DECISION |
| MP-011 | Low | Telemetry | M2 | `reportPlayback` privacy-trap exists in the protocol but has no UI control to fire it. Ship the control or document it as dead surface. | AUD-10 | OPEN-PRODUCT-DECISION |
| MP-012 | Medium | Sync | M2 | Micro-drift (<40 ms) corrections are deliberately suppressed. Confirm the threshold is the intended UX before beta. | AUD-12 | OPEN-PRODUCT-DECISION |
| MP-013 | Medium | Provider Shared | M7 | Enable Provider Shared mode (Phases 20–27) or keep gated for V1. PRD §109 requires explicit owner sign-off; capture of Widevine pages commonly yields black frames. | PRD §109; `providers/sync.rs:316` | OPEN-PRODUCT-DECISION (gated off today) |
| MP-014 | High | Release | M10 | Sign/notarize: ad-hoc signing today (`signingIdentity: "-"`); needs an Apple Developer ID ($99/yr). Updater (auto-update) not implemented — decide whether V1 ships without it. | PRD Phase 32 | OPEN-PRODUCT-DECISION |

## Blocked — needs an external resource

| ID | Sev | Component | Milestone | Blocker | Acceptance test | Status |
|---|---|---|---|---|---|---|
| MP-020 | High | Whole app | M2/M8 | **Two-device validation never performed.** All networking/sync evidence is loopback-based. Needs two real machines on a tailnet. | O1–O51 rows LIVE-VERIFIED in `ONBOARDING_MANUAL_CHECKLIST.md` | BLOCKED |
| MP-021 | High | Provider sync | M6 | Netflix/Prime/JioHotstar: no real provider page has ever been loaded in tests. Needs signed-in accounts. | S1–S16 LIVE-VERIFIED in `PROVIDER_VERIFICATION_CHECKLIST.md` | BLOCKED |
| MP-022 | Medium | Onboarding | M3 | 30/51 onboarding checklist rows need a human on real machines. | rows move to LIVE-VERIFIED | BLOCKED |
| MP-023 | Medium | Network cert | M8 | 10 Mbps college-network certification (PRD §29) never run. | certification run logged | BLOCKED |
| MP-024 | Medium | CI evidence | M0 | GitHub Actions results could not be queried in this batch (no `GH_TOKEN`; GitHub not connected to the workspace). Last verified CI: run `35508509335` @ `ac0f721` (2026-10) green on macOS+Windows. | fresh `gh run list` on the baseline SHA | BLOCKED (re-run when connected) |

## Fixed — kept for the record (acceptance test named)

| ID | Sev | Component | Issue (was) | Origin | Evidence it is fixed |
|---|---|---|---|---|---|
| MP-030 | Critical | Companion pairing | `InvalidCharacterError` on ~74% of pairing keys: unpadded base64url decoded as strict base64 | remediation 1 | `extension/background.test.js` + fix in protocol encode |
| MP-031 | Critical | QUIC transport | Any handshake-completing peer received the full room event stream unauthenticated | remediation 2 | `an_unauthenticated_peer_never_receives_room_events`; fingerprint pinning verified (SHA-256, 0-RTT off); peer cap = 1 with compile-time assert |
| MP-032 | High | Sync | `Lagged` receiver crash → session death | remediation 4 | unit + integration coverage |
| MP-033 | High | Companion | Replay/MAC gaps; shared signing vector across message kinds | remediation 5/6/6b | protocol v2: per-kind MAC vector, strict kind gate, oversized/empty frame rejection |
| MP-034 | High | Media | Guest mpv rendered black: ffmpeg built without network protocols | remediation 23; commit `12efab6` | runtime built with network protocols; `real_range_server_playback_test` passes on macOS. **Windows parity assumed from identical flag, not exercised** |
| MP-035 | Medium | Chrome mgmt | Sequenced test flakiness on shared process-global Chrome state | 2026-12-09 session | chrome provider suites green across repeated runs |
| MP-036 | Medium | Chrome mgmt | Spurious "profile busy" right after lease release; unbounded lock wait | 2026-12-09 session | bounded 2 s retry; suite green 8× |
| MP-037 | High | Test infra | Every test binary unlocked the *real* Keychain, popping dialogs and wedging the suite | 2026-12-09 session | `AppRuntime::new_with_emitter` uses fakes under `cfg(test)`; suite green 12× |
| MP-038 | High | Companion | macOS accepted sockets inherit the listener's non-blocking flag → slow extension handshakes dropped unanswered | 2026-12-09 session | flag cleared; regression test red without fix |
| MP-039 | Medium | YouTube embed | Loopback read timeout 500 ms (set once, not renewed) → delayed requests hit BrokenPipe | 2026-12-09 session | 5 s per-connection timeout; suite green |
| MP-040 | Medium | Sync | Deadline ceiling + chunk_index overflow + attempts saturation in transfer/cache paths | remediation 10/12/13/16 | unit tests |
| MP-041 | Low | Quality | `mpv_set_option` handle leak (code-review only); clippy nonminimal_bool; README test guidance wrong | remediation 14/21/22 | clippy `-D warnings` clean |
| MP-042 | Medium | Sync | SequenceTracker reorder window could be abused to bypass the strict watermark | ADV (audit §2) | strict watermark enforced at the choke point; mutation-tested |
| MP-043 | Medium | QUIC | Stale session generations could cross-authenticate | ADV | generation rejection tests |
| MP-044 | Medium | Chrome | Chrome process-tree cleanup leak (zombie renderer after abort) | ADV | process-tree kill test |
| MP-045 | Medium | Release | Version gate lived in a `workflow_dispatch`-only workflow and could be bypassed by the release path | ADV-03; AUD-09 | `release.yml` now `uses: ./.github/workflows/version-consistency.yml` and `needs:` it before building |
| MP-046 | High | Supply chain | Shipped Windows `mpv-2.dll` was downloaded with **no integrity check** | ADV-08 | SHA-256 pin in `build.yml`/`release.yml`: "Refusing to stage an unverified DLL" |
| MP-047 | Medium | Release | Release script masked a libmpv staging failure → could ship a degraded installer | ADV-06 | staging failure now fails the job |
| MP-048 | Medium | Sync | Uncalibrated drift projection (`recalibrate_window` ignored → negative drift applied) | ADV-01 family | three red-first tests, mutation-controlled |
| MP-056 | Medium | Friends | Interrupted acceptance marked the invite `ACCEPTED` before the friend row existed; the invitation was then unrecoverable and every retry refused as "already used" | M4A | `interrupted_acceptance_is_completed_without_consuming_it_twice`; one transaction in `accept_friend_invite` |
| MP-057 | Low | Friends | Two live links from one device could both be accepted, creating two friendship rows for one identity | M4A | `a_newer_invitation_supersedes_the_stale_one_from_the_same_device` |
| MP-058 | Low | Friends | An unanswered outgoing link could not be withdrawn; the pending queue carried no expiry or fingerprint | M4A | `revoke_sent_invite` + `outgoing_friend_invites`; browser fixture at 390/1280 px |
| MP-072 | High | Social sync | The host merged a guest's `SocialSync` verbatim, so a guest could store history rows attributed to a third device and tombstones overwriting another participant's records — forged ownership, and one participant's consent redistributing another's history | M16B independent security audit of `apply_peer_event` | `host_drops_social_records_a_guest_cannot_own` (red before `SocialSnapshot::retain_owned_by` was applied on the host) |
| MP-073 | High | Group playback | `EpisodeAdvance` was applied without checking the sender, so any authenticated guest could move the room's episode; only the host was ever granted that control | M16B audit — `apply_peer_event` branch had no `host_device_id` check | `a_guest_cannot_advance_the_episode` (guest advance ignored, host advance applied) |
| MP-074 | High | Phone remote | `authenticate_mobile` never enforced `DEVICE_IDLE`; idle devices were purged only when the server started, so a lost phone kept a working token for as long as the desktop ran | M16B audit — expiry only in `mobile_start` | `a_phone_idle_past_the_window_is_refused_and_forgotten` (401 and the row is deleted) |
| MP-075 | Medium | Phone remote | The listener answered connections serially and each socket read restarted its timeout, so one silent or trickling client blocked every phone request | M16B audit — accept loop called `serve` inline; timeout set once per read | `a_silent_client_does_not_hold_the_listener`, `a_trickling_client_is_cut_off_at_the_deadline`; four workers, 16-deep queue, absolute 10 s deadline, joined workers on stop |
| MP-076 | Medium | Phone remote | Any `Host`/`Origin` was answered: after a DNS rebind a foreign page could act same-origin, and any site on the phone could post pairing attempts to the tailnet address | M16B audit — no Host or Origin check before routing | `a_rebound_host_or_foreign_origin_is_refused` (bound address/loopback only, 403 otherwise) |
| MP-077 | Medium | Bundled libmpv runtime | The shipped LGPL FFmpeg was configured with `--disable-everything` and a video/audio demuxer allowlist, so it contained **no subtitle demuxer and no subtitle decoder at all**. `sub-add` therefore failed with `MPV_ERROR_COMMAND` ("Can not open external file") for every `.srt`, `.ass` and `.vtt`, and the same gap would have hit embedded text tracks — external subtitle support could never have worked in a packaged build. | M17A: real-player test failed with mpv code -12; `strings libavformat.62.dylib` swept for `subrip`/`ass`/`webvtt` found none; `scripts/build-libmpv-macos.sh` confirmed `--disable-everything` with no subtitle components | `scripts/build-libmpv-macos.sh` enables the subtitle demuxers/decoders; `real_native_surface_e2e::bundled_libmpv_reports_and_switches_real_tracks_through_production_player` adds the committed SRT fixture, asserts it appears in libmpv's track list, `sid` matches and it can be disabled/re-selected. Rebuilt runtime on this machine: 2/2 e2e passed | FIXED (M17A) — runtime rebuilt and re-signed locally; a packaged `build-libmpv-macos.sh` run on a clean machine is the release gate |
| MP-078 | Low | Playback diagnostics | M17A: `PlaybackAdvancedSnapshot` kept the previous media's active-subtitle claim after the room changed. `leave_party`, `create_local_party` and `join_party` cleared `AppSnapshot.playerTracks`, but nothing reset the advanced state, so Settings › Playback kept showing the last movie's subtitle zone and language with nothing loaded. | M17A audit of the room-reset sites in `app_runtime.rs` against the writers of `PlaybackAdvancedState::note_subtitle_tracks` | `PlaybackAdvancedState::forget_media_tracks` is called from the three room-boundary commands in `lib.rs`; `leaving_a_room_forgets_the_previous_medias_subtitle_claim` | FIXED (M17A) |
| MP-079 | High | Friend invitations | Accepting a link wrote a `friends` row from the **recipient's** local copy of an unsigned offer. The issuer never learned of it, so one device could show a friendship the other did not have, and a link the issuer had revoked still worked because nobody asked the issuer anything. | M17B audit of `accept_friend_invitation` against the signed-link design in `friends/mod.rs` | `friends::exchange::an_acknowledgement_verifies_only_for_the_invitation_it_answers`, `friends::exchange::an_acknowledgement_cannot_be_rebound_to_another_acceptor`, `friends::handshake::two_databases_and_two_identities_become_friends_over_the_wire`, `app_runtime::friendship::tests::acceptance_creates_the_friendship_and_binds_the_identity` | FIXED (M17B) — acceptance is signed by the acceptor, the issuer applies it in one transaction and signs the outcome; nothing is claimed until that answer verifies |
| MP-080 | High | Friend invitations | Revocation was local-only: `revoke_friend_invite` updated the issuer's row, and a link already pasted into a chat was still accepted by any device holding it. | M17B audit of `revoke_friend_invite` and the absent acceptance-time check | `friends::handshake::a_link_withdrawn_before_the_acceptance_arrives_is_refused_over_the_wire`, `apply_incoming_friend_acceptance` returns `Revoked` even when the nonce would otherwise be spendable | FIXED (M17B) — the issuer's current row decides at acceptance time; the refusal is signed and shown to the recipient |
| MP-081 | Medium | Friend invitations | The provisional contact row was written under the invite's peer key as spelled on the wire (no trailing dot), while every lookup uses the normalised FQDN. The accepted contact was therefore unfindable and the accept command answered `MP-FRIEND-005`, so a correct exchange looked like a spent link. | M17B: five runtime accept tests failed with that code while the signed outcome was `Accepted` | `storage::sqlite::tests::a_confirmed_acknowledgement_promotes_the_contact_and_a_refusal_removes_it` plus the runtime accept tests; `normalise_peer_key` is applied at every friend-row write | FIXED (M17B) |
| MP-082 | Low | Web shell | `#boot-splash` in `index.html` is a fixed `inset: 0` overlay and stayed in the DOM for ~280 ms after React mounted: a 60 ms delay, a 220 ms opacity fade, and a 4 s safety net when `transitionend` never fired. The app's first frame, or the web-build message on a plain page load, was painted underneath it, which the phone-width browser check reported as two overlapping text elements ("Movie Party" and the runtime notice). | M17B UI verification at 390 px, reproducible per page load and gone once measured ~60 ms later | `src/main.tsx` commits the first frame with `flushSync` and removes `#boot-splash` in the same turn; the browser check reports 0 overflow, clipped-text, overlap and low-contrast findings at 390, 768 and 1440 px | FIXED (M17B) |

## M0B adversarial re-audit — verification of register entries (2026-12-09)

Fresh audit of `integration/m0a-baseline` @ `12efab6` plus the uncommitted
2026-12-09 session fixes. Full method, evidence and prioritised repair order
live in `docs/M0B_REPORT.md`. Summary of what this re-audit changed:

**Confirmed still accurate against current source**
- MP-001/002/003/004/040/042/048 (sync family): drift/consensus/state-machine
  re-read — `DriftCorrection` refuses uncalibrated correction, `V1_PARTICIPANT_COUNT = 2`
  asserted, transfer validates `payload.len() == chunk_len(manifest, index)`
  before writes (`media/transfer/mod.rs:245,266`).
- MP-006, MP-007, MP-008: re-run — link still broken; prettier drift now 85
  files; `pnpm audit --prod` reports **no known vulnerabilities** (all
  advisories dev-only).
- MP-015 (guest presenting host device id): guard present at `network/quic.rs:2562`.
- MP-023 gate: Provider Shared mode still pinned off — `shared_available: false`
  at `providers/sync.rs:316`, tests pin it.
- MP-031: unauthenticated-peer isolation and duplicate/replay sequence gates
  present (`validate_authenticated_sequence`, `quic.rs:2508`; tests
  `quic.rs:3571,4045`).
- MP-038/039: fixes intact (`companion.rs:235-237` non-blocking clear +
  10 s socket timeouts; youtube embed 5 s per-connection timeout).
- MP-003/F49: range server bounds + fd-exhaustion non-panic path intact
  (`media/stream/range_server.rs:245`).

**New findings (M1A)**: MP-050 (above) — QUIC accept-loop resource bound. No other new critical or high defect found; M1A re-verified MP-031 (pre-auth event gate), MP-15 (host-id binding), MP-16 (host-side invite expiry), MP-18 (single peer slot) and per-command sender+sequence binding still hold in `network/quic.rs`.

**M1B re-audit result**: MP-051/MP-051a/MP-052 (above) — dependency and history findings; the companion stack (base64url keys, full-payload MAC with `sequence`+`kind` bound, protocol v2 check, persisted sequence, 32 KiB frame cap, worker-suspension recovery, constrained capabilities) and URL validation (`safe_url`: scheme allow-list, no credentials, no private/loopback in remote links) re-verified with their existing regression tests; no new defect found. `pnpm audit --prod` is clean.

**New findings (M2A)**: MP-053 (suffix ranges), MP-054 (guest-side source-integrity binding), MP-055 (track-selection gap, fixed in M16) — see `docs/M2A_REPORT.md` for the full Local Perfect playback-path audit and verification evidence.

**Disproven / downgraded**: none — every M0A entry checked matched current
source.

**Not runnable in this environment (unchanged)**
- `cargo audit`: advisory-db fetch is blocked by the workspace sandbox
  (lock-file error); no RustSec scan this batch.
- Real-provider acceptance rows in `PROVIDER_VERIFICATION_CHECKLIST.md`:
  current counts 17 BLOCKED / 2 LIVE-VERIFIED / 1 UNVERIFIED (needs signed-in
  provider accounts; not present).
- `docs/ONBOARDING_MANUAL_CHECKLIST.md`: 36 UNVERIFIED / 20 AUTOMATED /
  8 REASONED / 3 LIVE of 66 rows — physical onboarding proof outstanding.
- GitHub Actions evidence (MP-024): still no `GH_TOKEN` in this workspace.

**Updated test baseline (all run 2026-12-09 on the current tree)**
- `npx vitest run` — 477 passed / 0 failed.
- `npx tsc --noEmit` — exit 0. `npx eslint . --max-warnings=0` — exit 0.
- `cargo test --lib --offline -- --test-threads=1` — 758 passed / 0 failed /
  5 ignored.
- All 16 integration binaries (`--test-threads=1`) — 99 passed / 0 failed,
  including `real_audio_test`, `real_playback_smoke_test`,
  `real_range_server_playback_test`, `real_native_surface_e2e`,
  `real_sw_render_test`, `real_eof_detection_test`.
- `cargo clippy --all-targets --all-features --offline -- -D warnings` — exit 0.
  `cargo fmt --check` — exit 0.
- `cargo build --release --offline` — exit 0 (finished, optimized).
- `pnpm audit --prod` — no known vulnerabilities.

## Where the user-named audit topics live

- **Generic-link dispatch** → MP-021 context: `GenericProviderAdapter` targets a single visible tab and refuses to guess (`BATCH6_SUBSCRIPTION_PROVIDER_REPORT.md`); catalogue-vs-generic-error signal (S11) unverified; the no-universal-compatibility statement lives in `COMPATIBILITY_MATRIX.md`.
- **Companion security** → MP-030/033/038/005.
- **macOS HTTP playback** → MP-034 (fixed via `12efab6`).
- **Range-server memory** → MP-003.
- **QUIC authentication** → MP-031/043.
- **Retry handling** → MP-004/040.
- **Synchronization** → MP-001/002/012/042/048.
- **Friend invitations** → pairing key fix MP-030; invitation expiry tested (`MP-FRIEND-*` codes); remaining gap is physical only (MP-020).
- **Safari** → out of scope for V1 (see `COMPATIBILITY_MATRIX.md`); managed Chrome is the only sanctioned browser surface.
- **Provider readiness** → MP-021; `PROVIDER_BASELINE_AUDIT.md`.
- **Release integrity** → MP-045/046/047/014.

## M18A (generic website negotiation)

| ID | Issue | Status |
|---|---|---|
| MP-084 | The ten-scenario generic-website browser matrix (`src-tauri/src/providers/generic_browser_matrix.rs`) cannot complete here: every launched headless Chrome accepts a CDP page socket, then `Page.navigate` never answers and the five-second read times out (`Io("Resource temporarily unavailable (os error 35)")`). Scenarios are `#[ignore]`d with that reason; run `cd src-tauri && cargo test --lib generic_browser_matrix -- --ignored --test-threads=1` on an unrestricted host. | OPEN (environment) |
| MP-085 | Chromium cannot play HLS without a bundled script player. No dependency was added; pages are reported as `HlsUnsupported` and stay manual. Bundling `hls.js` is an approval decision. | OPEN (decision) |
| MP-086 | Safari native HLS is modelled (`WebsiteSupport::NativeHls`) but no Safari build exists, so it is unverified. Do not advertise it. | OPEN (unbuilt surface) |
| MP-087 | A guest's social edit never left the device. `broadcast_social` (`src-tauri/src/app_runtime/social.rs`) fed only `send_host_event`, which writes to the host's own fan-out channel, so a recommendation, vote or watchlist change made by a guest sat in that guest's local database. It now mirrors `broadcast_watchlist`: with an authenticated client present the converged snapshot goes up the client→host channel and the host merges and fans out. | FIXED (M19A) |
| MP-088 | `advance_episode` had no role guard, ended parties counted as active, and selecting an episode marked it watched before anything played. The guard now runs first (`MP-EP-002`), `RoomState::Ended` is no longer active, and `mark_episode_played(transition_id)` marks an episode only once its transition reaches playback (idempotently). | FIXED (M19A) |
| MP-089 | Shared social frames carried `media_id`, the owner's local file handle, so any peer in the room received the path of another owner's media. `prepare_for_sharing`, `Recommendation::redacted_for_peers` and `Episode::redact_for_peers` strip it; the source fingerprint is kept so identity comparison still works. | FIXED (M19A) |
| MP-090 | Merging a redacted peer row erased the handle the device already held for its own record (`merge_items`, `recommend::merge_one`). A handle the device holds is now kept when the incoming row cannot supply one. | FIXED (M19A) |
| MP-091 | "Schedule" on a shared watchlist row opened the schedule form but the shell discarded the entry it was given (`src/components/AppShell.tsx`), so the form opened on the active party's film or an empty picker and the user scheduled a different movie. The tapped entry is now carried into `ScheduleView` as `initialMedia` and beats the active party's media; an explicit file pick still wins. | FIXED (M19A) |

