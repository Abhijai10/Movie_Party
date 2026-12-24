# Movie Party — Authoritative Requirements Ledger

## M40B closure status (0.9.13 candidate)
MP-220: source/version/protocol and actual package inspection wired; matching Windows and hosted/physical/Safari trusted acceptance remain open. MP-221: old auto-publication/attachment routes removed; exact complete-set signed offline promotion gate; public promotion remains HOLD. MP-222: ordinary runtime closure, no-X11 source recipe, resource-seal and immutable archive path repaired; exact clean hosted repeat remains unverified. M37B and M37C arbitrary remote Web Cinema portions explicitly deferred by the owner; not accepted as completed. See [M40B engineering and owner-operated physical gates](../M40B_RELEASE_ENGINEERING.md). No wider private-beta or public GO inferred from same-Mac tests.

Created 2026-12-12 by batch M16A during the M16–M22 closure cycle.
Branch: `integration/m0a-baseline`. Baseline audited: `5d75501`; ledger built
from the current tree at `e06ac8e` plus the M16 provenance fix. Since M27A
(2026-12-16) the active development branch is `main`; the branch named here is
the historical baseline and no longer receives new work.

This file supersedes milestone numbering in `MASTER_ROADMAP.md` wherever the two
disagree. The roadmap's M0–M11 ladder is the canonical *V1* milestone naming;
M12–M15 were never given roadmap rows and exist only as later batches
(`BATCH11`–`BATCH14`, `docs/M15_REPORT.md`), so this ledger names them by
capability and states which definition they came from.

## How a requirement earns a status

| Status | Meaning |
|---|---|
| VERIFIED ON REAL HARDWARE | The user-facing operation was performed on physical equipment, with the build SHA recorded. |
| VERIFIED WITH REAL SINGLE-MACHINE COMPONENTS | The real runtime, real files and real OS facilities were driven by a test on one machine (for example bundled libmpv). |
| AUTOMATED-ONLY | Only tests, fixtures or compilation prove it. No physical run. |
| PARTIALLY IMPLEMENTED | Part of the chain exists; at least one link (UI control, execution, acknowledgement or state) is missing. |
| BLOCKED | Cannot proceed without external equipment, accounts, permission or an owner decision. |
| UNSUPPORTED | Deliberately not offered; must never be advertised as working. |
| NOT IMPLEMENTED | No production code path exists. |

A building block — a policy struct, an arg builder, a fixture, an uninvoked
method — is **never** counted as a completed feature. The "Production entry
point" column names the command or UI control a person actually reaches.

## 1. V1 milestones (M0–M11)

| ID | Requirement | Origin | Production entry point | Runtime implementation | Side effect | Automated evidence | Physical evidence (SHA) | Status | Remaining work / acceptance test | Batch |
|---|---|---|---|---|---|---|---|---|---|---|
| R-001 | App builds and runs on macOS with SQLite and identity | M0 | Tauri app | `src-tauri/src/lib.rs`, `storage/sqlite.rs`, `identity/` | Window opens; DB created | `cargo test`, `npm run build` | BATCH14 dmg bundling FAILED (5d75501) | AUTOMATED-ONLY | Package a bundle and launch it; accept when a signed build opens cold | M21 |
| R-002 | Schema migrations are append-only and tested | M0 | startup | `storage/sqlite.rs` | Schema at `CURRENT_SCHEMA_VERSION` | migration tests assert against `CURRENT_SCHEMA_VERSION` | none | AUTOMATED-ONLY | none | — |
| R-003 | Version is consistent across manifests | M0 | About row | `version-consistency.yml`, `package.json`, `tauri.conf.json` | Same version reported | CI workflow (manual dispatch) | none | AUTOMATED-ONLY | run workflow once on the branch | M21 |
| R-010 | Local libmpv playback of original-quality files | M1 | `enter_cinema` → native surface | `media/player/*`, `playback/runtime.rs` | Real frames and audio | `real_native_surface_e2e`, `real_playback_smoke_test` | bundled dylib exercised on this machine (M16) | VERIFIED WITH REAL SINGLE-MACHINE COMPONENTS | audible output and a second viewer | M21 |
| R-011 | Range server streams the file to the guest | M1 | party transfer | `media/stream/`, `range` server | Bytes served with bounds | `real_range_server_playback_test`, `real_sw_render_test` | loopback only | AUTOMATED-ONLY | two-device transfer run | M21 |
| R-012 | Cache and preload obey budget | M1/M3 | automatic | `media/cache/`, `media/manifest` | Disk bounded | `m3_closure`, `m3_integration` | none | AUTOMATED-ONLY | none | — |
| R-013 | Embedded audio/subtitle tracks are selectable | M1 | track menu in cinema | `media/player/tracks.rs`, `playback_tracks` | libmpv `aid`/`sid` changes | `real_native_surface_e2e` (M16/M17A), `tracks.rs` unit tests | bundled dylib, this machine | VERIFIED WITH REAL SINGLE-MACHINE COMPONENTS | two devices picking different tracks | M21 |
| R-014 | Subtitle style reaches the picture | M11 | personalization panel | `set_playback_subtitle_style` → `LocalPlayer::set_properties` | libmpv `sub-*` properties applied | same e2e (MP-067) now reads `sub-scale`/`sub-pos` back from libmpv, not just the map | bundled dylib, this machine | VERIFIED WITH REAL SINGLE-MACHINE COMPONENTS | visual check with a styled subtitle file | M21 |
| R-015 | A participant can load their own subtitle file | M17A | track menu → "Load subtitle file…" → `pick_subtitle_file` → `add_external_subtitle` | `LocalPlayer::add_subtitle_file` (`sub-add`), `tracks::validate_external_subtitle`, `AppSnapshot.playerTracks` | New subtitle track appears in libmpv's track list and becomes `sid` | `real_native_surface_e2e` (committed SRT fixture, sid round-trip, disable/re-select), `tracks.rs` validation tests, `cinemaEndState.test.ts` wiring, `App.test.tsx` HUD rows | bundled dylib rebuilt with subtitle demuxers, this machine (MP-077) | VERIFIED WITH REAL SINGLE-MACHINE COMPONENTS | captions visibly on screen; a packaged build from `build-libmpv-macos.sh`; two devices with different files | M21 |
| R-020 | Party pairing over QUIC + Tailscale | M2 | `create_local_party` / `join_party` | `network/`, `room/` | Peers connect, state syncs | `m2_integration` | **never** on two devices | AUTOMATED-ONLY | two-device pairing run; accept when both peers report the same room state | M21 |
| R-021 | Sync state machine and consensus | M2 | play/pause/seek | `sync/`, `playback/runtime.rs` | Both sides commit the same position | `m2_integration`, `m3_m4_e2e` | none | AUTOMATED-ONLY | two-device drift run | M21 |
| R-022 | Drift guard and resync | M2 | automatic | `sync/` | Position converges | unit + loopback tests | none | AUTOMATED-ONLY | noisy-network run | M21 |
| R-023 | Tailscale readiness and onboarding copy | M2 | onboarding screens | `tailscale_access.rs`, `src/onboarding/` | User is told what to do | onboarding tests | 30/51 copy rows unverified on humans | PARTIALLY IMPLEMENTED | human walkthrough of the remaining rows | M21 |
| R-030 | Transfer with integrity check | M3 | automatic | `media/transfer/` | Guest file matches host | `m3_closure`, `host_guest_wiring` | loopback only | AUTOMATED-ONLY | two-device transfer | M21 |
| R-031 | Scheduling (create, list, accept) | M3 | schedule screen | `scheduling/`, `create_and_broadcast_schedule`, `list_schedules` | Party scheduled and broadcast | schedule tests, source contracts | none | PARTIALLY IMPLEMENTED | edit, delete, media swap and preload exist as commands (`update_and_broadcast_schedule`, `update_schedule_media`, `update_schedule_preload`, `delete_schedule`) but **no frontend caller**; M23A re-check at `77e374e`: 169 registered commands, the same five uncalled (with `create_schedule`), and no edit/delete control in `ScheduleView.tsx`; accept when the schedule screen edits and deletes | M21; M23A |
| R-032 | Cinema UI with overlays | M3 | cinema view | `src/views/CinemaView.tsx` | Controls shown over the picture | `cinemaEndState.test.ts` | browser-checked at 390/1280 | PARTIALLY IMPLEMENTED | physical pass on a real film | M21 |
| R-033 | Chat and reactions | M3 | chat panel | `chat/`, `send_chat_message`, `send_reaction` | Messages delivered | chat tests | none | AUTOMATED-ONLY | two-device chat | M21 |
| R-034 | Privacy, ghost mode, shared controls | M3 | privacy panel | `privacy/`, `set_privacy_mode`, `set_ghost_mode`, `set_shared_controls` | Policy applied | privacy tests | none | AUTOMATED-ONLY | two-device check | M21 |
| R-035 | Retention prompt keeps or removes the copy | M3 | `RetentionPrompt` | `retention_*` | File kept or deleted | retention tests | none | AUTOMATED-ONLY | physical delete check | M21 |
| R-040 | Two-person call (audio/video) | M4 | call panel in cinema | `call/`, `set_call_mode`, `set_microphone_enabled`, `set_camera_enabled` | Live media between peers | call signalling tests, `webrtc` loopback | no real two-person call observed | PARTIALLY IMPLEMENTED | group UI, measurement and reporting remain outstanding; accept when a real two-person call is placed and measured | M22 |
| R-041 | Device pickers and ducking | M4 | settings → Call | `call/mediaDevices`, `set_call_ducking` | Chosen devices and ducking apply | `mediaDevices` tests | none | AUTOMATED-ONLY | physical device switch | M22 |
| R-050 | Managed Chrome and YouTube adapter | M5 | `launch_provider` / YouTube driver | `providers/chrome/`, `providers/youtube/` | Tab detected, play/pause/seek | provider tests | Y1 live-verified (earlier build) | PARTIALLY IMPLEMENTED | S1–S16 YouTube flows; accept when each flow passes against a signed-in tab | M22 |
| R-060 | Netflix / Prime / Hotstar adapters | M6 | provider chooser | `providers/{netflix,prime,hotstar}` | Sync a subscription page | adapter tests | **no real provider page has ever been loaded** | BLOCKED | provider accounts; S1–S16 | M22 |
| R-061 | Generic link adapter | M6 | provider chooser → generic | `providers/generic.rs`, `discover_generic_media` | Picks a single visible candidate | generic tests | none | PARTIALLY IMPLEMENTED | catalogue-versus-error signal (S11) | M22 |
| R-070 | Provider Shared capture (video from a tab) | M7 | none — gated off | `providers/sync.rs` returns `shared_available: false` | Nothing captured | tests assert the refusal | none | UNSUPPORTED | owner sign-off (§109) plus a DRM-safe capture decision; must stay off until then | M22 |
| R-080 | Resilience under failure and chaos | M8 | automatic | `resilience/` | Recovers or reports | chaos/robustness suites (loopback) | 10 Mbps network certification never run | AUTOMATED-ONLY | college-network certification | M21 |
| R-090 | Cross-platform behaviour | M9 | Windows build | platform-specific modules | Parity | Windows CI 2026-10-04 green | no human has used a Windows build; no notarization | PARTIALLY IMPLEMENTED | Windows human pass; Apple Developer ID | M21 |
| R-100 | Personal beta release | M10 | release workflow | `release.yml`, `release-gates.yml` | Signed artefact | gates | blocked | BLOCKED | two-device run, provider accounts, Developer ID, updater decision | M21 |
| R-110 | Post-V1 research (hardware encode, vBrowser) | M11 | none | — | none | none | none | NOT IMPLEMENTED | out of scope until V1 closes (§111) | M22 |

## 2. Later batches (M12–M15 as executed)

| ID | Requirement | Origin | Production entry point | Runtime implementation | Side effect | Automated evidence | Physical evidence (SHA) | Status | Remaining work / acceptance test | Batch |
|---|---|---|---|---|---|---|---|---|---|---|
| R-120 | Friends, watchlist, social view | M12 (friends/social batch) | friends, watchlist, social screens | `friends/`, `watchlist/`, `social/` | Lists persist and sync | `watchlistContracts`, `friends` tests, friendship tests | none | AUTOMATED-ONLY | two-device friend states; M19A closed guest→host delivery, redaction and the watchlist→schedule wire (R-170, R-178–R-181, R-183) | M19A/M22 |
| R-121 | Continue watching and episodes | M12 | home rail, episode list | `continue_watching/`, `social/episodes.rs` | Positions advance | unit tests | none | AUTOMATED-ONLY | physical pass; M19A closed host-authoritative transition and watched-on-play (R-171–R-177, R-182) | M19A/M22 |
| R-122 | Personalization: subtitle style (real), quality mode (policy only) | M12/M15 | personalization panel | `set_playback_subtitle_style` (applies), `set_playback_quality_mode` (records) | Style changes the picture; quality mode only reports | style: e2e (M16); quality: `playback/commands.rs` tests | style: bundled dylib | PARTIALLY IMPLEMENTED | no consumer of `ModeGateReport` exists in playback, so adaptive quality does not downshift a source; accept when a decision changes what is delivered, or keep it labelled policy-only | M22 |
| R-123 | Playback sharing grants | M15 | personalization panel → share | `grant_playback_share` / `revoke_playback_share`, `media/sharing.rs` | Share offered and revoked | sharing tests | none | PARTIALLY IMPLEMENTED | share acceptance on a second device | M22 |
| R-124 | Picture-in-picture | M15 | personalization panel | `playback/pip.rs`, `set_playback_picture_in_picture` | Window floats | pip tests | none | AUTOMATED-ONLY | physical PiP window check | M22 |
| R-125 | Playback measurement | M15 | personalization panel | `run_playback_measurement`, `playback/measure.rs` | Timing report shown | measurement tests | none | AUTOMATED-ONLY | run on real film | M22 |
| R-126 | Transcode / hardware encode | M15 | none | `media/transcode.rs` builds `EncodeCommand` | **nothing is executed** | arg-builder tests only | none | PARTIALLY IMPLEMENTED | no production caller spawns the command; accept when a transcode starts, reports progress and produces a file | M22 |
| R-127 | Companion browser bridge (native host) | M11A | browser extension ↔ host | `companion/`, `companion-host/` | Account actions executed after consent | companion tests; `companion-host/tests/entry_point.rs` now drives the real binary | none | AUTOMATED-ONLY | one real browser session | M22 |
| R-128 | Mobile companion (LAN) | M11A | mobile screens | `mobile/`, `src/views/mobile*` | Remote control of the room | mobile tests | none | AUTOMATED-ONLY | one phone on the LAN | M22 |
| R-129 | Safari extension | M9 | Safari app | `safari/`, `scripts/make-safari-extension.sh` | Session converts | build script only | both Swift sources type-check against the macOS 27.2 SDK and the packaging logic was driven against stubbed `xcrun`/`xcodebuild`; no real build, load or pairing (`MP-094`, `MP-095`, `docs/M18B_REPORT.md` §2) | PARTIALLY IMPLEMENTED | build and load in Safari — owner installs Xcode | M22 |
| R-130 | Provider Shared measurement and reporting | M13 continuation | — | `playback/measure.rs` (local only) | No reporting path | none | none | PARTIALLY IMPLEMENTED | reporting and group measurement are absent; accept only when the owner defines what is reported and a command carries it | M22 |

## 3. Closure cycle (M16–M22)

| ID | Requirement | Origin | Entry point | Implementation | Side effect | Automated evidence | Physical evidence | Status | Remaining work | Batch |
|---|---|---|---|---|---|---|---|---|---|---|
| R-160 | Track selection through production player | M16 | track menu | see R-013 | libmpv switches | `real_native_surface_e2e` | bundled dylib, this machine | VERIFIED WITH REAL SINGLE-MACHINE COMPONENTS | two-device independence | done |
| R-161 | TMDB attribution in app | M16 | home wall, watchlist | `MovieCarouselHero`, `WatchlistView` | Required sentence visible | `watchlistContracts` | browser-checked | AUTOMATED-ONLY | none | done |
| R-162 | Generator reproduces fixture of record | M16 | `scripts/make-test-media-macos.sh` | `fps = 30` | Regeneration is stable | `fixture_properties` (red at 15, green at 30) | none | AUTOMATED-ONLY | none | done |
| R-163 | Build provenance (Git SHA + version) | M16A | diagnostics / About | `build.rs` → `AppMetadata.gitSha`, camelCase wire | Version and commit shown | `metadata_*` tests | none | AUTOMATED-ONLY | none | M16A |
| R-164 | Documentation reconciled with source | M16A | — | this ledger, roadmap, registers, matrices | Trackers match source | link and ledger checks | — | DONE | keep current as batches land | M16A |
| R-165 | Two-device physical validation | M10/M21 | — | — | — | — | — | BLOCKED | two machines on one tailnet; accept when R-020/021/033/040 all pass physically | M21 |
| R-166 | Notarized release | M10/M21 | release workflow | — | — | — | — | BLOCKED | Apple Developer ID ($99/yr) | M21 |
| R-186 | Accepting an invitation is a mutual, revocable exchange | M17B | "Accept invitation" in `FriendsView` → `accept_friend_invitation` | `friends/exchange.rs`, `friends/handshake.rs`, `network/friend_channel.rs`, `app_runtime/friendship.rs` | Signed acceptance → issuer applies it in one transaction → signed acknowledgement; the recipient only then holds a friend | `friends::exchange` (8), `friends::handshake` (4), `app_runtime::friendship::tests`, `storage::sqlite::tests` (v11→v12, spent/expired/unknown/collision, 24-round accept-vs-revoke race), `friendInviteContracts.test.ts` | none | AUTOMATED-ONLY | two devices over a real tailnet: accept, then both host a party | M22 |
| R-187 | A revoked or expired link can never establish friendship | M17B | `revoke_friend_invite` (issuer), acceptance card (recipient) | `storage::apply_incoming_friend_acceptance`, `friends::handshake::run_acceptance` | Revocation outranks acceptance at the moment the claim arrives; the refusal is signed and shown | `a_link_withdrawn_before_the_acceptance_arrives_is_refused_over_the_wire`, `an_expired_link_is_refused_over_the_wire_and_both_sides_record_it`, storage revocation/expiry refusals | none | AUTOMATED-ONLY | physical run with a link revoked before the other side accepts | M22 |
| R-188 | The friend screen reuses a live invitation instead of minting another | M17B | Friends screen mount → `friend_invite_signed` | `AppRuntime::friend_invite_signed` (cached invite, storage is the authority) | Repeated mounts show the same link; a revoked or expired one is replaced only when a new one can be made | `a_second_mount_hands_back_the_same_invitation_until_it_is_revoked` | none | AUTOMATED-ONLY | none | — |

## 4. IPC command coverage

169 commands are registered in `src-tauri/src/lib.rs` (M23A recount at
`77e374e`; M16A counted 159 — ten handlers were added since and none removed).
Every command the frontend invokes is registered (no dangling
`invoke` names). That last point was **false between `c8aa172` (M20B) and M23A**:
`cancel_playback_transcode` and `playback_picture_in_picture_state` were defined
and invoked from `src/backend/appRuntime.ts` but omitted from
`generate_handler!`. The playback panel calls the first one, so cancelling a
rendition reached a missing command; M23A registered both (MP-127). Five
registered commands have **no frontend caller** and no Rust-internal caller;
they are reachable only by hand-crafted IPC:

| Command | What it would do | Consequence |
|---|---|---|
| `create_schedule` | create without broadcasting | dead: superseded by `create_and_broadcast_schedule` |
| `update_and_broadcast_schedule` | edit a schedule and tell guests | schedule editing unreachable |
| `update_schedule_media` | swap the scheduled film | unreachable |
| `update_schedule_preload` | change preload policy | unreachable |
| `delete_schedule` | delete a schedule | **a user cannot delete a scheduled party** |

These are recorded as PARTIALLY IMPLEMENTED in R-031 and as open items in
`ISSUE_REGISTER.md` (MP-068). No frontend control was found whose backend
behaviour is absent. `remove_party_member` and `set_party_uplink_bps` were wired
in M19B (`ParticipantRoster`, `PartyCapacityPanel`), closing MP-069 and R-184.

## 5. M19A closure (social, watchlist, history, episodic playback)

Audit of the M8B, M9B and M12 surfaces against their original requirements. A
module existing was not treated as the requirement being met: four defects
(MP-087–MP-090) and one missing wire (MP-091) were found where the code was
present but the behaviour was not. Evidence names below are test functions that
run in this repository; nothing here rests on a two-physical-device run.

| ID | Requirement | Origin | Entry point | Implementation | Side effect | Automated evidence | Physical evidence | Status | Remaining work | Batch |
|---|---|---|---|---|---|---|---|---|---|---|
| R-170 | A guest's social edit reaches the host | M8B/M19A | recommendations, votes, watchlist | `broadcast_social` sends the converged snapshot up the authenticated client→host channel (`MP-087`) | Host merges and fans out | `host_guest_wiring::guest_social_edit_reaches_the_host` (loopback QUIC, real command path) | none | AUTOMATED-ONLY | two physical devices | M19A |
| R-171 | Only the host advances the authoritative playlist | M12/M19A | episode list | `advance_episode` role guard first (`MP-EP-002`) (`MP-088`) | A guest's advance is refused before any state is read | `m13_group_runtime::a_guest_cannot_advance_the_episode`, `::a_guest_command_cannot_move_the_playlist_on` | none | AUTOMATED-ONLY | two physical devices | M19A |
| R-172 | An episode is watched only once it plays | M12/M19A | episode list | selection leaves `watched` alone; `mark_episode_played(transition_id)` marks it when playback starts, idempotently (`MP-088`) | Watch history and progress stay honest | `m13_group_runtime::an_episode_is_not_watched_when_it_is_merely_selected` | none | AUTOMATED-ONLY | — | M19A |
| R-173 | A transition carries a source identity | M12/M19A | `EpisodeAdvance` | `EpisodeSourceIdentity` + `fingerprint_source` (16 hex of SHA-256 over kind and handle) | Peers can compare copies without receiving the path | `social::episodes::a_source_fingerprint_identifies_the_handle_without_shipping_it` | none | AUTOMATED-ONLY | the fingerprint identifies the handle, not the bytes | M19A |
| R-174 | The guest validates the source before teardown | M12/M19A | transition pump | `verify_source` → Verified / MetadataOnlyMatch / Mismatch / Missing / Stale (`MP-EP-010..014`); duration may only weaken a verdict | A refused transition leaves the current session playing | `m13_group_runtime::an_advance_announcing_a_different_copy_is_refused_before_any_teardown` | none | AUTOMATED-ONLY | — | M19A |
| R-175 | The new episode is served without reconnecting | M12/M19A | `QuicServer` media handler | `local_media` is a shared handle; `set_local_media` swaps the advertised file in place | The room keeps its connection and session generation | `m13_group_runtime` transition tests over the loopback server | none | AUTOMATED-ONLY | — | M19A |
| R-176 | Readiness consensus then start through the coordinator | M12/M19A | `host_begin_transition_playback` | Play is gated on the room's readiness; the start goes through the unified coordinator | Playback begins only with the room ready | `m13_group_runtime` transition tests | none | AUTOMATED-ONLY | host must press Play when guests are not yet ready | M19A |
| R-177 | Missing, stale and non-host advances are refused and hold the room | M12/M19A | transition pump | explicit refusal codes; a stale `transition_id` cannot tear down a newer session | Room stays on the current episode | `m13_group_runtime::a_missing_episode_and_a_stale_announcement_are_refused`, `::an_advance_from_a_member_that_is_not_the_host_is_dropped` | none | AUTOMATED-ONLY | — | M19A |
| R-178 | Shared social frames carry no private handles | M8B/M19A | `prepare_for_sharing` | `media_id` stripped from recommendations and episodes; `source_fingerprint` kept (`MP-089`) | Peers never receive another owner's path | `social::tests::shared_frames_carry_no_private_source_handles` | none | AUTOMATED-ONLY | — | M19A |
| R-179 | A redacted peer row never erases the owner's handle | M8B/M19A | `merge_items`, `merge_one` | merge keeps a handle the device already holds (`MP-090`) | A round trip cannot blank the owner's own record | `m13_group_runtime::a_redacted_peer_row_never_erases_the_owner_s_handle` | none | AUTOMATED-ONLY | — | M19A |
| R-180 | A device that shares nothing sends nothing | M8B | `prepare_for_sharing` consent gate | sharing is off by default and gates every outbound row | Nothing leaves the device | `social::tests::a_device_that_shares_nothing_sends_nothing` | none | AUTOMATED-ONLY | — | M19A |
| R-181 | Watchlist add, remove, vote, mark watched converge after reconnect and restart | M9B | watchlist screen | signed merge with tombstones and per-voter votes | Offline edits converge; deletions propagate | `social::tests::two_devices_that_edited_offline_converge_after_one_exchange`, `social::history::a_tombstone_still_travels_so_a_deletion_reaches_peers`, `watchlist_mutations_round_trip_through_storage`, `storage::social::recommendations_round_trip_with_their_votes` | none | AUTOMATED-ONLY | — | M19A |
| R-182 | Continue-watching resumes the right source and position without reopening private URLs | M9B | home resume rail | resume rows store position and a private-ref decision; a credential-bearing link is never auto-reopened | The user re-chooses rather than silently reopening a signed URL | `continue_watching` module tests | none | AUTOMATED-ONLY | — | M19A |
| R-183 | A schedule can be created from the shared watchlist | M9B/M19A | watchlist row → schedule form | the tapped entry pre-fills the form and beats the active party's film (`MP-091`) | The scheduled movie is the one the user tapped | `watchlistContracts.test.ts` "M19A — a watchlist entry pre-fills the schedule form" (source contract) | none | AUTOMATED-ONLY | the schedule screen needs the Tauri runtime, so the browser check sees the web-build gate | M19A |

| R-184 | A group party seats, shows and controls every participant | M19B | Lobby roster, ready-check roster, cinema roster overlay, capacity panel | `ParticipantRoster`, `PartyCapacityPanel`, `GroupRosterOverlay` over `snapshot.participants`; `remove_party_member`, `set_party_uplink_bps`; the N-ary gate projects the roster onto the coordinator | Every seated device is one row with its own connection, readiness, buffer and role; the host removes one member without ending the party; capacity names measured/configured/conservative provenance and the limiting factor | `m13_group_runtime` group tests (36), `p2Contracts.test.ts` "M19B — the party roster is every seated device" | none | AUTOMATED-ONLY | three-plus devices in one live room, real uplink measurement during a group stream, UI render at 390/1280 | M19B |
| R-185 | Group voice/video connects every seated member independently over one shared camera/mic | M19C | Cinema group call strip and focused call tile | `src/call/peerMesh.ts` (one `RTCPeerConnection`, remote stream, generation and stats per member; capture acquired once), per-sender routing (`signal.fromDeviceId`), pair-level glare/dedupe/stale drop, one ICE restart then `MP-CALL-013`, `callCapacity.ts` gate; Rust refuses an untargeted group SDP (`MP-CALL-016`) | A signal reaches only its sender's pair; mute/camera/privacy reach every link without renegotiation; one failed or removed pair leaves the rest connected; leaving closes all connections and stops capture once; video only within the measured capacity | `peerMesh.test.ts` (15), `groupCallContracts.test.ts` (8), `callCapacity.test.ts` (6), `an_unaddressed_call_signal_in_a_group_is_refused` | none | AUTOMATED-ONLY | 3+ physical devices, per-peer bandwidth and encoder cost (`docs/M13_REPORT.md` checklist) | M19C |

## 6. Physical evidence index

| Build | Claim | Verdict |
|---|---|---|
| `5d75501` | macOS + VM on different tailnets | **FAIL** — two-device run never executed (BATCH14) |
| `5d75501` | dmg bundling | **FAIL** — staging volume unwritable |
| pre-M16 builds | Y1 YouTube live check | passed at that time; not re-run on current HEAD |
| current HEAD | bundled libmpv track + property operations | passed on this machine (M16) |
| current HEAD | every other physical claim | **none — re-run required** |

## 6. Status summary

83 requirements are recorded: 66 from M0–M19A (R-001–R-188), 15 from the
M20–M22 closure (R-190–R-204) and 2 from the M24B remediation (R-205–R-206).
M23A recounted the table rather than trusting the previous summary: the three
M17B friendship rows had reused R-124–R-126 and are renumbered R-186–R-188 in
section 3.

- **VERIFIED WITH REAL SINGLE-MACHINE COMPONENTS:** 9 — R-010, R-013, R-014,
  R-015, R-160 (local playback and track work), R-196 (frozen `.app`), R-198,
  R-199 and R-200 (the macOS candidate and its signed metadata).
- **AUTOMATED-ONLY:** 50 — proven by unit, loopback or bundled-runner tests, not
  by two physical devices.
- **PARTIALLY IMPLEMENTED:** 13 — R-023, R-031, R-032, R-040, R-050, R-061,
  R-090, R-122, R-123, R-126, R-129, R-130, R-197, each with the missing link
  named.
- **BLOCKED:** 8 — R-060 and R-100 (provider accounts), R-165 (two devices),
  R-166 (notarization), R-201 (CI/RC workflow run), R-202 (two-device and
  provider acceptance), R-203 (installed-app acceptance), R-204 (final push).
- **UNSUPPORTED:** 1 (R-070, Provider Shared capture, deliberately off).
- **NOT IMPLEMENTED:** 1 (R-110, post-V1 research).
- **DONE:** 1 (R-164, reconciliation — kept current as batches land).

No requirement is marked complete on the strength of a state update, a fixture,
a policy struct or an uninvoked method.

## 7. M20–M22 closure rows (added by M22A)

Section 6 counts these rows with the rest. The evidence column names the test or
artifact check, and the status classes mean exactly what section "How a
requirement earns a status" says.

| ID | Requirement | Origin | Production entry point | Runtime implementation | Side effect | Automated evidence | Physical evidence (SHA) | Status | Remaining work / acceptance test | Batch |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| R-190 | Pairing a phone creates a device credential and desktop permissions are enforced | M20A | `mobile.rs` pairing + command gate | capability set per device; session generation stamped at authorisation | command applied or refused with `MP-MOB-*` | HTTP suite and shipped-`app.js` DOM tests | none | AUTOMATED-ONLY | physical phone | M20A |
| R-191 | The phone receives only the fields its capability permits | M20A | `snapshot_from_state` for mobile | no invite code, media paths or peer ids; titled plans, guest-only pending schedule | smaller payload, no secret leakage | snapshot field tests | none | AUTOMATED-ONLY | physical phone | M20A |
| R-192 | Stale polls/commands cannot alter a newer state or pairing | M20A | `mobile-web/app.js` refresh/command path | poll sequence marks; command carries its pairing id | old failure cannot blank a live view; old command can't touch new pairing | four runtime tests on the bundled `app.js` | none | AUTOMATED-ONLY | physical phone foreground/background | M20A |
| R-193 | The encoder job is supervised end to end | M20B | `media/encode.rs`, command path | consent, fingerprint, safe output, cancel/timeout/quota/progress, libmpv decode check, cleanup | new file only; original untouched | avconvert suite (7 tests) | none | AUTOMATED-ONLY | a real feature-length encode | M20B |
| R-194 | A rendition switch is one room transaction | M20B | `playback/rendition.rs`, `app_runtime/rendition_switch.rs` | per-device prepare/commit/abort keyed by switch id; commit at captured position | both peers open the same file or nobody moves | rendition tests + loopback | none | AUTOMATED-ONLY | two physical devices | M20B |
| R-195 | Quality samples come from the player, not the panel | M20B | `playback/commands.rs` drain | runtime ring buffer drained by commands | adaptive stays opt-in | focused tests (7/7) | none | AUTOMATED-ONLY | long real playback | M20B |
| R-196 | A build is identifiable from inside the app; frozen `.app` starts | M21A | `build.rs` → `MOVIE_PARTY_GIT_SHA` → Diagnostics | version + SHA baked at compile time | About/Diagnostics shows both | plist/SHA stamp checks | `.app` from `1ade775` verified, window BLOCKED | VERIFIED WITH REAL SINGLE-MACHINE COMPONENTS | frozen build at each RC SHA | M21A |
| R-197 | Performance budgets are asserted, not estimated | M21B | certification harness | render budgets, startup, memory, soak | numbers recorded per run | `performance_certification` suite | software pixel path only, 180-min soak | PARTIALLY IMPLEMENTED | hardware video path; idle machine | M21B |
| R-198 | A macOS candidate is built from the exact release commit | M22A | `npx tauri build --bundles app` | LTO release build with bundled libmpv + notices | `.app` + zip + SHA-256 | artifact inspection (resources, plist, codesign, embedded SHA) | this machine, build SHA in `docs/M22A_REPORT.md` | VERIFIED WITH REAL SINGLE-MACHINE COMPONENTS | Windows artifact | M22A; M26B candidate rebuilt at `6532516f028f` (embedded SHA in Mach-O, version 0.9.9, ad-hoc signature, notices + libmpv staged; `dist/rc/m26b/`, SHA-256 `692165f5…`) |
| R-199 | Release metadata is signed and checksummed | M22A | `scripts/release/manifest.mjs` | Ed25519 over a canonical manifest; SHA-256 per asset | manifest + .sig + SHA256SUMS | create/verify/tamper-check run locally | none | VERIFIED WITH REAL SINGLE-MACHINE COMPONENTS | public key commit + owner secret custody | M22A; M26B re-ran create/verify on the new candidate (fingerprint `f4ef9d48…`) and re-proved tamper refusal for an edited manifest and an appended-byte artifact |
| R-200 | Third-party notices ship inside the artifact | M22A | `scripts/release/generate-notices.mjs` → `third-party/` resource | 562 crates + 229 npm packages + LGPL texts | file in `Contents/Resources/third-party/` | `--check` + artifact inspection | this machine | VERIFIED WITH REAL SINGLE-MACHINE COMPONENTS | Windows packaging check | M22A; M26B bundle inspected: `third-party/THIRD_PARTY_NOTICES.md` present |
| R-201 | CI/RC workflows run on the release SHA | M22A | `ci.yml`, `rc-build.yml` | — | — | — | none | BLOCKED | push + `gh workflow run --ref <sha>` (needs token) | M22A; M26B: `GITHUB_TOKEN` still unset, nothing dispatched on `6532516f028f` |
| R-202 | Two-device and provider acceptance at the release SHA | M21A/M22A | physical procedure | — | — | — | none | BLOCKED | two machines + provider accounts + browser permission | M22A; M26B: six-step owner confirmation in `docs/M26B_REPORT.md` §5, unrun |
| R-203 | Installed-app acceptance (Applications install, launch, playback) | M22A | owner Mac | — | — | — | none | BLOCKED | owner authorisation under the Keychain/browser rule | M22A; M26B: procedure §5, unrun |
| R-204 | The final commit is on the remote and the working tree is clean | M22A | git | — | — | — | `git status`, `git ls-remote` | BLOCKED | M22A: local tree clean; push needs `GITHUB_TOKEN`. M23: commits `617f183`, `42f404b`, `052f4b8`, `8316031`, `f4678f3` and the batch's docs corrections remain local; one push attempt returned `fatal: could not read Username for 'https://github.com': terminal prompts disabled`. M23A: local commits `2fd8559` and `54f278b` sit on top of `77e374e`; `git fetch` succeeds (public read) but `git push origin integration/m0a-baseline` fails identically (`terminal prompts disabled`); `GITHUB_TOKEN` is unset and the credential helper is `osxkeychain`, which the project rule forbids using. The remote tip is still `7302396`. Owner saves `GITHUB_TOKEN` in the Vault, then pushes. M27A: `origin/main` and `origin/integration/m0a-baseline` are both at `70261d6` and both are ancestors of local `main` (`bdd53da5` plus the batch's docs commit), so both are fast-forwardable with no conflict; the push failed with `terminal prompts disabled` again (`GITHUB_TOKEN` unset, `credential.helper=osxkeychain` unused per the Keychain rule); all commits remain local and untracked `docs/release-public-key.pem` keeps the tree non-clean. Owner: save `GITHUB_TOKEN` in the Vault, then `git push origin main` and `git push origin main:integration/m0a-baseline`. | M22A; M23; M23A; M26B; M27A (M24A–M27A commits remain local; push blocked on token, see `docs/M27A_REPORT.md`) |

## 8. M24B remediation rows (added by M24B)

| ID | Requirement | Batch | Where | Evidence | Acceptance | Environment | Status | Remaining | Last seen |
|---|---|---|---|---|---|---|---|---|---|
| R-205 | A scheduled screening can be edited, re-pointed at a movie, re-timed and deleted, and the change converges on every participant, survives a restart and never resurrects a deleted or cancelled schedule | M24B | `src-tauri/src/storage/sqlite.rs`, `src-tauri/src/app_runtime.rs`, `src/backend/appRuntime.ts`, `src/views/HomeView.tsx`, `src/views/ScheduleView.tsx` | tombstones (`Deleted`), updates bounded to `Planned`/`WaitingForPeer`/`Accepted`, edit/delete affordances in Home, edit mode in the form | `cargo test --lib -- scheduling` (20 pass), `cargo test --lib -- storage::sqlite::tests` (64 pass, includes the restart test), `npx vitest run src/views/p2Contracts.test.ts` | in-process runtime + real SQLite file on this machine | AUTOMATED-ONLY | the same edit driven from two packaged apps over Tailscale, and a DST/clock-change run | M24B |
| R-206 | A phone retry after a lost response does not repeat a chat, reaction, seek, toggle or schedule answer | M24B | `src-tauri/mobile-web/app.js`, `src-tauri/src/app_runtime/mobile.rs` | per-command `requestId`, one automatic retry under the same id, server-side applied-id set (bounded, rolled back on refusal) | `cargo test --lib -- app_runtime::mobile` (34 pass), `npx vitest run src/views/mobileCompanionContracts.test.ts` (18 pass) | real HTTP listener on loopback with injected keystore | AUTOMATED-ONLY | a real phone losing Wi-Fi mid-command | M24B |
| R-207 | Repeated delivery of an already-applied rendition commit re-acknowledges with the correct switch and media id without reloading, seeking, restarting or raising a stale-switch error; applied-switch state is bounded and cleared on room generation change | M28A | `src-tauri/src/app_runtime/rendition_switch.rs`, `src-tauri/src/app_runtime.rs` | bounded ledger scoped to room generation + media id + switch id; clear on `bump_session_generation` | no player mutation on replay; ack reaches host | `app_runtime::rendition_switch::tests` (3 replay/ledger/reconnect tests), QUIC loopback `a_commit_acknowledgement_reaches_the_host_with_its_switch_and_media` | loopback QUIC + synthetic `LocalPlayer`; no two-device run | AUTOMATED-ONLY | two-device packet-loss run | M28A |
| R-208 | A stale asynchronous prepare/encode result cannot replace a newer prepared rendition, write an error into another room generation or clear a newer served-rendition slot | M28A | `src-tauri/src/app_runtime/rendition_switch.rs` | epoch/generation/media checks before applying guest result; host ownership checks in `prepare_room_rendition` and slot-matching `clear_served_rendition` | newer offer and served slot survive; stale result discarded | `stale_preparation_results_cannot_replace_a_newer_offer_or_write_an_error`, `host_clear_served_rendition_only_clears_the_slot_it_owns` | synthetic async runtime | AUTOMATED-ONLY | none | M28A |
| R-209 | After commit retry exhaustion a reconnecting guest discovers the host's canonical media/rendition and canonical commit (position + play/pause), recovers it or records an explicit recoverable error, and never blocks the room for a disconnected seat | M28A | `src-tauri/src/app_runtime.rs`, `src-tauri/src/app_runtime/rendition_switch.rs` | `reconcile_guest_canonical_media` on reconnect; `PeerAuthenticated` re-sends pending commit; bounded 4 × 1.5 s retries; `MP-RENDITION-008` explicit failure | canonical manifest/commit applies; original preserved on failure | `retry_exhaustion_keeps_canonical_commit_for_reconnect_without_blocking_others`, `reconnecting_guest_applies_the_canonical_commit_without_a_stale_switch_error`, `failed_canonical_reconciliation_is_explicit_and_preserves_the_original_media` | loopback host-events + synthetic runtime; reconnect QUIC transport not exercised end-to-end | AUTOMATED-ONLY | loopback reconnect with real QUIC listener | M28A |
| R-210 | Renderer readiness is proven by real open/decode/audio/timeline/seek/buffer checks before a guest applies/acknowledges a rendition; a guest open failure keeps the original media and surfaces explicit `MP-RENDITION-007` | M28A | `src-tauri/src/playback/rendition.rs`, `src-tauri/src/app_runtime/rendition_switch.rs` | capability/commit split: prepare proves manifest + chunk, commit runs `inspect_open_local_player` then `validate_rendition_preflight`; failure calls `restore_guest_original_session` | all readiness dimensions validated; original path restored | `playback::rendition::tests` preflight/inspect tests; `rendition_switch::tests` open-failure test; existing `m20b_room_rendition_tests::a_failed_host_open_withdraws_the_offer_and_keeps_the_original_served` | synthetic `LocalPlayer`; real bundled libmpv preflight not run | AUTOMATED-ONLY | real libmpv open/decode/seek preflight on device | M28A |
| R-211 | Adaptive bandwidth switches require meaningful measured savings (timeline-normalised bitrate ≥10% and ≥250 kbps), ineffective tiers are remembered, tier oscillation is blocked, manual decode-cost switches carry explicit semantics, original quality stays default and untouched (MP-118) | M28A | `src-tauri/src/media/quality.rs`, `src-tauri/src/app_runtime.rs`, `src-tauri/src/playback/commands.rs` | `RenditionBenefitGuard`, `assess_rendition_benefit`, pre/post encode checks, cache cleanup on rejection | no ineffective adaptation or oscillation; original preserved | `media::quality::tests` (3 MP-118 tests), `mp_118_blocks_ineffective_adaptive_tier_and_allows_manual_decode_choice` | synthetic sizes/durations; no new encode soak | AUTOMATED-ONLY | real encode of an inefficient ladder (reuses M21B MP-118 measurement) | M28A |
| R-212 | Simultaneous phone requests carrying one device id and request id execute at most once; id reuse with a different payload or replacement room is refused; completed ids expire, the table stays bounded, and duplicates are answered only after fresh auth/authorization checks; after restart the cache is empty (documented, not durable exactly-once) | M28B | `src-tauri/src/app_runtime/mobile.rs` | atomic `reserve_mobile_command` (`CommandRecord` with canonical payload + session generation + `in_flight`), `Condvar` wait, 300 s TTL / 256 cap / 64 in-flight, `recheck_mobile_command` before cached responses and state | no double execution from concurrent requests, auth-bound cached responses | `simultaneous_requests_with_one_request_id_execute_once`, `reusing_a_request_id_with_a_different_payload_is_refused_over_http`, `reusing_a_request_id_in_a_replacement_room_is_refused`, `a_narrowed_or_revoked_device_cannot_read_a_cached_success`, `completed_request_ids_expire_and_stay_bounded` | real loopback HTTP listener + temporary SQLite; no physical phone | AUTOMATED-ONLY | physical phone retry/reload/two-tab run against a packaged desktop | M28B |
| R-213 | The phone projection hides Deleted/Cancelled/Completed/Failed schedules, strips paths, provider URLs and credential-looking diagnostics, carries no invite credentials, and reports storage read failures instead of empty collections | M28B | `src-tauri/src/app_runtime/mobile.rs` | live-status schedule filter, `phone_safe_diagnostic`, `mobile_room` returns `Result` and maps read errors to 409 `MP-MOB-009`; read gated by `ViewRoom`, mutations per action capability | least-privilege projection with explicit read/mutation capability mapping | `the_phone_projection_hides_deleted_tombstones_and_private_diagnostics`, existing projection/capability tests, `app_runtime::mobile::tests` 41 pass | in-process/loopback with injected keystore; no physical device | AUTOMATED-ONLY | physical phone projection check | M28B |
| R-214 | Schedule edits are atomic against delete/cancel races, tombstones survive restart/stale updates, and a schedule deleted or cancelled before or during preload start is not claimed, counted, notified or broadcast as transferring | M28B | `src-tauri/src/storage/sqlite.rs`, `src-tauri/src/app_runtime.rs` | conditional `edit_schedule` UPDATE; `schedule_status` re-check after claim and after executor start in scheduler; `update_and_broadcast_schedule_media` refuses 0-row edits and invalid times | no stale edit success or obsolete transfer announcement | `edit_schedule_never_reports_success_on_a_tombstone`, `deleted_and_cancelled_schedules_cannot_be_claimed_for_preload`, `schedule_deleted_while_preload_starts_is_not_announced_as_transferring`, `storage::sqlite::tests` 68 pass, `schedule` lib 23 pass, `m4_closure` schedule 11 pass | temporary SQLite files on T7; synthetic executor; no two-device run | AUTOMATED-ONLY | physical two-device schedule sync row and real preload transfer while deleting | M28B |
| R-215 | Failed durable schedule/watchlist writes return errors and preserve the prior row; stale live watchlist copies cannot resurrect a newer tombstone while a genuinely newer restore wins by LWW | M28B | `src-tauri/src/storage/sqlite.rs` | abort triggers prove error propagation; watchlist upsert tombstone guard; existing conflict resolution preserved | durable commit errors surfaced; tombstones preserved | `failed_schedule_edit_commit_returns_error_and_preserves_the_row`, `failed_watchlist_commit_returns_error_and_keeps_the_durable_row`, `stale_offline_watchlist_copy_cannot_resurrect_a_deleted_entry` | in-memory SQLite with abort triggers | AUTOMATED-ONLY | on-disk disk-full run on a packaged desktop | M28B |

| R-216 | Lobby and Cinema consume each new authoritative chat ID once, including when the capped history does not grow; Ghost/Privacy suppresses chat bodies without dropping unread state | M31A | `src/chat/roomChat.ts`, `src/chat/useRoomChat.ts`, Lobby/Cinema | bounded room-generation ID registry | queue and ingestion regressions | frontend component model | AUTOMATED-ONLY | physical two-device navigation | M31A |
| R-217 | Chat confirms the exact ID with the host, retries the same ID, and rejects stale room commands; chat and reactions stay bounded | M31A | `app_runtime.rs`, `network/quic.rs`, `chat/mod.rs` | authenticated acceptance, per-room retry ledger and history cap | loopback M2 integration | local QUIC | AUTOMATED-ONLY | two-device packet-loss run | M31A |
| R-218 | Authenticated room/friend links go to explicit review after prerequisites; native queue is acknowledged one link at a time and leaving a different active room is deliberate | M31A | `deep_link_queue.rs`, `useNativeInvites.ts`, `AppShell.tsx` | native FIFO, bounded dedup, room-generation guard, explicit review | queue unit tests | isolated runtime | AUTOMATED-ONLY | installed OS protocol launch | M31A |
| R-219 | Older boot reads and command results cannot replace newer authoritative room state or apply stale UI continuations | M31A | `app_runtime.rs`, `useAppSnapshot.ts`, `AppShell.tsx` | process-lifetime revision plus ordered merge | frontend race regression | isolated model | AUTOMATED-ONLY | none for the model; physical packaged flow separate | M31A |

| R-220 | Dark default, existing warm Light, stored preference set before first app paint; switching never resets the live session | M31B | `public/mp-theme.js`, `src/app/theme.ts`, `ThemeControl.tsx`, `index.html` | same-origin boot and root appearance store | first-paint/blocked-storage and controls tests | isolated frontend | AUTOMATED-ONLY | installed restart and active party | M31B |
| R-221 | All desktop surfaces share the semantic palette; film stays untinted and black-backed | M31B | `src/styles.css`, desktop views and overlays | one token system; film/QR contrast roles separate | both-palette contrast tests | numerical/component evidence | AUTOMATED-ONLY | actual video, platform colors | M31B |
| R-222 | Buttons, forms, states and focus share compact/settings/standard/hero dimensions; readable labels and touch targets | M31B | `Button.tsx`, `CinemaButton.tsx`, CSS | shared variants, motion preference, focus and wrapping | real component markup | isolated frontend | AUTOMATED-ONLY | keyboard/zoom pixels on hosted and installed | M31B |
| R-223 | Setup actions remain accessible, and contextual Friends help does not compete with link invitations | M31B | `TailscaleSetupView.tsx`, `FriendsView.tsx` | scroll, disclosure, correct install wording and preserved commands | real Tailscale markup and existing friend contracts | isolated frontend | AUTOMATED-ONLY | hosted visual gate | M31B |
| R-224 | File actions/titles, Lobby roster and social controls, and full-window Discover behave at desktop widths | M31B | Create, Lobby, roster, call tile and Discover views | contained wrapping, in-flow chat/call and separate bounded content shell | roster render and responsive contract tests | isolated frontend | AUTOMATED-ONLY | hosted screenshots and installed fullscreen | M31B |
| R-225 | Settings separates browser and mobile pairing without replacing IPC; visual acceptance is reproducible on an isolated runner | M31B | `SettingsView.tsx`, `scripts/test-m31b-visual.mjs` | compact provider actions and hosted fixture matrix | full frontend gates, hosted job pending | not run as a browser here | CONDITIONAL | exact SHA CI, screenshots and installed DPI | M31B |

| ID | Requirement | Milestone | Source | Product behavior | Evidence | Scope | Status | Remaining acceptance | Origin |
|---|---|---|---|---|---|---|---|---|---|
| R-226 | Persist global browser, per-provider overrides and local setup/profile labels; report availability honestly | M32A | `browser_preferences.rs`, Settings | Separate setup from live readiness; no browser-account data | preference round trip, route mapping | local | AUTOMATED-ONLY | installed platforms, real accounts | M32A |
| R-227 | Guide opt-in extension, one-browser host registration, provider-only permission, pairing/unlink/expiry | M32A | `CompanionSettings.tsx`, Chromium helper, popup and companion | No auto-install; signed local frames | manifest/worker/stdio/expiry suites | local | AUTOMATED-ONLY | installed Chrome/Edge permission and pairing | M32A |
| R-228 | Existing-browser room creation and independent guest route feed the same playback coordinator | M32A | provider chooser/room/playback and browser adapters | Guest chooses own local profile; official YouTube and managed separate | real two-runtime loopback Chrome→Edge, coordinator receipt | protocol + rooms, synthetic media | AUTOMATED-ONLY | physical title play/sync and browser controls | M32A |
| R-229 | No stale tab, document, selection, room or generation keeps command authority | M32A | companion protocol v4 and worker | exact receipt, bounded terminal outcomes and explicit reselection | same-URL document, tab departure, lost ACK, supersession and unlink | local | AUTOMATED-ONLY | provider ads, episodes and actual browser restart | M32A |
| R-230 | Safari separate containing app signs, loads and communicates on a supported device | M32A | `scripts/make-safari-extension.sh`, `safari/`, Safari adapter | desktop contains no extension; Safari not ready until verified | source checks and dry-run only | Command Line Tools | BLOCKED | full Xcode, supported signing, Safari permission and live owner test | M32A |

## M32B — Streaming discovery and exact preparation

| ID | Requirement | Milestone | Source | Product behavior | Evidence | Scope | Status | Remaining acceptance | Origin |
|---|---|---|---|---|---|---|---|---|---|
| R-231 | Distinct movie/TV search and honest country-specific offers | M32B | `tmdbDiscovery.ts`, `StreamingPartySetup.tsx` | Debounce/cancel, bounded metadata cache, explicit region and availability categories; labels and credit, no entitlement claim | Synthetic catalogue tests | Local | AUTOMATED-ONLY | live metadata | M32B |
| R-232 | Default simple streaming flow with manual fallback and authoritative pause | M32B | `StreamingPartySetup.tsx`, `provider_chooser.rs` | explicit legitimate destination, document-bound confirmation, real observed pause before room startup | Guided refusal and navigation tests; isolated hosted UI fixture pending | Runtime + synthetic media | AUTOMATED-ONLY | actual browser and accounts | M32B |
| R-233 | Preserve independent guest routes; never accept a different episode | M32B | `provider_room.rs`, `providers/selection.rs` | canonical provider and episode; visible recovery on denied or unavailable playback | Wrong episode unit test, existing loopback coordinator | Local | AUTOMATED-ONLY | physical guest/account and sync | M32B |
| R-234 | Continue watching uses a vetted provider route and observed position | M32B | `continue_watching.rs`, `AppShell.tsx` | reject stale/ambiguous resume, verify exact content and seek; no signed media addresses or account data | disposable in-memory DB and actual room creation | Local | AUTOMATED-ONLY | signed-in supported reader/seek | M32B |

## M33A — Transaction ownership and recovery

| ID | Requirement | Milestone | Source | Product behavior | Evidence | Scope | Status | Remaining acceptance | Origin |
|---|---|---|---|---|---|---|---|---|---|
| R-235 | Reject stale reconciliation, transfer and player mutations | M33A | `guest_media_tx.rs`, `rendition_switch.rs`, `app_runtime.rs` | Room, connection, source, operation and player/cache ownership; preserve newer state | Deterministic success/failure, supersession and real QUIC role-switch barrier | Local | AUTOMATED-ONLY | physical lifecycle | M33A |
| R-236 | Stage, validate and either install or discard a replacement | M33A | `app_runtime.rs`, `media/cache/mod.rs`, `range_server.rs` | Bounded, muted speculation, source verification, preserve original, safe stage cleanup | Cache collision and real rendition trace | Local runtime | AUTOMATED-ONLY | physical storage interruption | M33A |
| R-237 | Recover a partial original without false readiness | M33A | `rendition_switch.rs`, creation and recovery IPC | Explicit pause and actionable canonical retry, retain existing verified data | Partial-cache regression and real reconnect | Local | AUTOMATED-ONLY | physical loss/recovery | M33A |
| R-238 | Idempotent authoritative rendition settlement | M33A | `rendition_switch.rs` | Arm ACKs before publication, no duplicate reload, no unverified live seat counts for resumption | Existing duplicate/stale ACK and real M28A cases | Local runtime | AUTOMATED-ONLY | physical reconnect | M33A |
| R-239 | Cancel and create using exact request ownership | M33A | `creation_tx.rs`, `lib.rs`, `AppShell.tsx` | Stage source before room, cancel its exact resources, old finally cannot affect a new attempt | Failure, prepublication/postpublication cancel and frontend IPC contract | Local | AUTOMATED-ONLY | actual browser/app cancellation | M33A |

## M33B — Room-scoped calls and private phone remote

| ID | Requirement | Milestone | Source | Product behavior | Evidence | Scope | Status | Remaining acceptance | Origin |
|---|---|---|---|---|---|---|---|---|---|
| R-240 | Discoverable, distinct Ghost and Privacy with safe exit | M33B | `CinemaControls.tsx`, `CinemaView.tsx`, `AppShell.tsx`, `app_runtime/social.rs` | Ghost keeps capture and playback unchanged; Privacy releases this device and does not reacquire on exit | Keyboard/markup, native mode semantics and deferred pointer/focus fixture | Local and hosted fixture | AUTOMATED-ONLY | Normal pointer/keyboard and playback on packaged app | M33B |
| R-241 | One opt-in call across room views | M33B | `useRoomCall.ts`, `RoomCallAudio.tsx`, `peerMesh.ts`, `webrtc.ts` | Lobby voice before playback; scoped links survive all room views; no solo acquisition; exact room ownership | Sender/device lifecycle unit tests, hook scope, runtime generation tests | Local | AUTOMATED-ONLY | Physical WebRTC hardware and two-device transitions | M33B |
| R-242 | Dedicated private remote and trustworthy mobile UI | M33B | `MobileCompanionSettings.tsx`, `HomeView.tsx`, `mobile-web/` | Home affordance, private link/code/QR, revocation, persistent themes, truthful command progress | Real bundled JS harness, existing phone server/concurrency tests, visual fixture | Local and hosted fixture | AUTOMATED-ONLY | Safari/iOS and Android device pairing and touches | M33B |
| R-243 | Reproducible fixture and mobile web export | M33B | `scripts/export-mobile-web.mjs`, `docs/PHONE_REMOTE.md` | Desktop still owns the service; developer fixture synthetic, no APK/IPA/PWA | Loopback HTTP fixture routes and byte-identical exports | Local | AUTOMATED-ONLY | Release artifact and final hosted visual workflow | M33B |

## P3 — Authorized connected-services boundary

| ID | Requirement | Evidence and status |
|---|---|---|
| R-244 | Do not imply a connected streaming account without genuine authorization | Settings displays no linked accounts and has an explicit official-site handoff only. Local UI/source and typed routing tests. |
| R-245 | Treat regional distribution offers separately from authorization and exact content | Existing TMDB/JustWatch categories; actual provider/player-confirmed public YouTube identity; other options browser only. Automated; no entitled service verified. |
| R-246 | Start eligible public embeds with no prerequisite system-browser launch | Owned creation and lease-bound official player observations enter the existing authority. Two-runtime standard QUIC fixture and current-ID/gate coverage; physical platforms remain unverified. |
| R-247 | Leave credentials, purchases, protected access and account controls on official services | No new account-link SDK, data store, capture, or purchase route. Explicit manual-room alternative; report [P3 evidence](../P3_CONNECTED_SERVICES_REPORT.md). |

## A2 — Measured performance and resource resilience

| ID | Requirement | Evidence and limits |
|---|---|---|
| R-248 | Reduce paused native render work without changing surfaces or gates | Pinned 1080p fixture, interleaved paused CPU samples and strict production libmpv/CALayer tests. Windows and physical screen acceptance remain unverified. |
| R-249 | Do not ship Settings and Discover on Home's eager graph | Vite before/after initial module bytes; aggregate under existing CI cap. Loading/error surfaces preserve the parent call/room shell. Native UI paint and hosted browser run are unverified. |
| R-250 | Prove ordinary control and teardown under bounded traffic | Real loopback transfers plus concurrent control, isolated roommate socket reuse and existing recovery suites; no claim about WAN shaping or sustained device usage. See [A2 report](../A2_PERFORMANCE_RESILIENCE_REPORT.md). |

### M32A amendment — optional browser compatibility

| ID | Requirement | Local evidence and limits |
|---|---|---|
| R-251 | In-app first; optional managed window only for an explicitly selected, locally verified current public video after compatible failure | Separate main-window IPC with authoritative context/readiness gating, stale/Privacy/refusal tests, guest selection replacement test and rendered UI/IPC fixtures. Real browser pending. |
| R-252 | External window is not readiness; retain room/social state and settle only an observed current-player command | Existing `RoomPlayback` managed adapter and exact target checks; fixture-owned open/close and chat, existing call and transport suite. No physical call or account acceptance claim. |
| R-253 | Manual/paired/built/verified are distinct, including Safari | P3 providers remain separate manual browsing. Current companion cannot prove the P3 player's public YouTube ID; Chrome/Edge protocol and Safari source/fixture wiring preserved but no new released playback claim. [M32A evidence](../M32A_OPTIONAL_BROWSER_FALLBACK_REPORT.md). |

### M32B amendment — verified catalogue and typed history

| ID | Requirement | Evidence / limits |
|---|---|---|
| R-254 | Exact normalized title/episode, scope-correct regional offers and attribution | TMDB movie/series/season contracts, synthetic episode mismatch/region/offer and rendered attribution tests. Season offers are explicitly not per-episode playback. |
| R-255 | Explicit supported source handoff, no automatic or fictional service claims | Actual saved provider IDs resolved server-side; user choices for existing official web, manual room and public YouTube. Only a genuine connected status affects ordering. No account or browser acceptance. |
| R-256 | Distinct native, direct, YouTube, site and provider continuation | SQLite fixture mapping and real file changed-at-path refusal, native path/content validation, source-type UI. YouTube and external positions are not automatically restored. |

### M33B amendment — room communication and visible modes

| ID | Requirement | Evidence / limits |
|---|---|---|
| R-257 | One call owner through Lobby, Ready, Cinema and playback/presentation changes | App shell owns one mesh and audio sink. Native, direct, YouTube and manual room authority fixtures; receiver mute/unmute/ended and rendered call tile tests. Physical voice/video not run. |
| R-258 | Distinct visible Ghost/Privacy and explicit device re-enable | Room toolbar, app fullscreen, anchored shortcuts. Capture revision applies to the desktop and an already-paired phone has no capture controls; late dual-track result stopped. Installed UI pending. |
| R-259 | Report real PiP capability, preserve the app controls | Native window state and Close affordance, display-only Mac window truthfully described. No call video/tile in native floating window; unsupported Windows and arbitrary integrated-web appropriately separate. |

### M34A — production reachability and resource bounds

| ID | Requirement | Evidence / limits |
|---|---|---|
| R-260 | Auditable production registrations and control reachability | Generated entry/callsite inventory with registration consistency test; [reviewed control families](PRODUCTION_CONTROL_REACHABILITY.md). Physical execution of every conditional control stays open. |
| R-261 | Distinguish failed Discovery from empty, loading and stale results | Query- and attempt-keyed search state with Retry; real IPC seam with empty/rejected fixtures. No provider authorization tested. |
| R-262 | Schedule and history cards report actual errors and acknowledged edits | Home retains a labelled stale read without enabling destructive edits; duplicates ignored in flight, subsequent refresh only after durable native acknowledgement. Existing schedule/remote authority retained. |
| R-263 | Companion popup status and unlink reflect accepted worker replies | Real popup script in isolated DOM fixture; rejected initial/active/unlink read paths proven, no actual browser installation claim. |
| R-264 | Cinematic, Balanced (default) and Low scope only decoration and optional local call stats | Pre-React persisted defaults verified in both palettes, source/native quality contract unchanged. [Timing and open measurements](M34A_PERFORMANCE_COMPARISON.md). |
| R-265 | Supported Cinema keyboard and dock controls share readiness and authorization | Exact typed shortcut chords use the same handlers as controls, do not consume form/overlay text, retain #17 room/Privacy checks. Installed focus interaction remains open. |

### Private 0.9.10 test packages

| ID | Requirement | Evidence / limits |
|---|---|---|
| R-266 | Build exact accepted main and identify the actual executable | d9e1d0a9b3f8, 0.9.10 lockstep in packages and the app; hosted CI #63 six jobs passed. macOS arm64 native Mach-O, deep links and complete runtime independently verified. |
| R-267 | Match browser and mobile artifacts to the actual test build | Chrome/Edge manifest, imports and compiled native host mode checked. All three phone web assets are identical in ZIP, source and real desktop binary. No standalone phone player or verified Safari containing app. |
| R-268 | Deliver immutable originals with working integrity checks | Ad-hoc signed Mac ZIP and extraction, exact file inventory, duplicate-safe handoff and archive tamper rejection. No authority to sign the release manifest. |
| R-269 | Provide an exact Windows installer and separate owner-operated physical acceptance | Exact matching private RC artifact delivered and verified (NSIS contents, AMD64 binary/native DLL, source, version and checksums). Physical installation, linked-browser and phone checks remain open. [Full checkpoint](../M35B_PRIVATE_TEST_PACKAGES.md). |

### Independent final 0.9.10 acceptance

| ID | Requirement | Evidence / limits |
|---|---|---|
| R-270 | Distinguish source/browser/native/install evidence and unsupported provider routes | [Final acceptance](../M35_FINAL_RELEASE_ACCEPTANCE.md) traces single owner, supported native MP4/WebM/public embed and manual paths, and keeps Windows/Safari/device/account gates separate. |
| R-271 | Publish only an exact and completely verified release; preserve rollback | Private artifacts immutable. Draft-before-public-signing sequencing, fresh hosted package verification, signed/installed acceptance, and physical upgrade/rollback are open. No publication. |

## Current M36A implementation evidence
| Requirement | Evidence / limits |
|---|---|
| Readiness and retraction across current source and seat | [Synchronized playback correctness](../M36A_PLAYBACK_CORRECTNESS.md) separates user intent, adapter observation, measured headroom and host receipt. |
| Never commit a superseded decoder or a stale countdown | The same report traces real two-decoder loopback tests, stalled preparation, live membership and the separate physical acceptance limit. |

## Current M36B implementation evidence
| Requirement | Evidence / limits |
|---|---|
| No fabricated sparse range following data loss or shutdown | [Cache durability report](../M36B_CACHE_DURABILITY.md): original red/green, real child-process termination, per-chunk verification, repair via existing worker. |
| Demand and group transfer progress, resource cleanup | Same report: three concurrent loopback guests, real native decoder/seek, repeated room teardown and explicit physical test limits. |

## Media and communication lifecycle
| Requirement | Local coverage / boundary |
|---|---|
| Same-video promotion, optional provider handoff, command deadlines/identity and bounded observations | [M36C report](../M36C_COMMUNICATION_LIFECYCLE.md), sections 1–2. Local React/Chromium, native adapter and official bridge fixture; actual third-party account playback not inferred. |
| Exact call/peer ownership; truthful device lifecycle, Privacy and Ghost | Sections 3–4 and 6: scoped signaling, retained history, two real Chromium renderers with generated devices, room transitions and explicit reacquisition. |
| Acknowledged chat and truthful reactions | Section 5: real authenticated loopback ACK/retry/deduplication, no authoritative offline reaction. |
