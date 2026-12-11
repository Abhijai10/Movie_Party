# Movie Party — M16B threat model and residual-risk register

Scope: the application as it stands on `integration/m0a-baseline` after M0–M16A,
with emphasis on surfaces added after M11 (group QUIC, phone remote, companion
bridge, social sync). It records what was audited, what was reproduced, what was
fixed, and what remains accepted.

## Assets

| Asset | Where it lives |
|---|---|
| Room media files and playback authority | host filesystem, `src-tauri/src/media`, playback coordinator |
| Room invitation secret (room id + join secret) | `movieparty://` link, `src-tauri/src/room/invite.rs`, 24 h TTL |
| Device identity key (Ed25519) | OS key store through `src-tauri/src/identity` |
| Social data: watch history, viewing stats, recommendations, episode playlists | per-device SQLite, `src-tauri/src/social` |
| Chat messages and call-signalling payloads | room bus, `src-tauri/src/network/quic.rs`, `src-tauri/src/call` |
| Phone bearer token and capability mask | desktop SQLite `mobile_devices`, phone `localStorage` |
| Companion pairing secret and the shared MAC key | OS key store + extension storage, `src-tauri/src/companion` |
| Build artifacts and dependency tree | CI, `Cargo.lock`, `pnpm-lock.yaml` |

## Trust boundaries

- **T1 — tailnet peers (QUIC).** Only devices holding the invitation and a device
  key may join; the host is the authority for room state, episodes and media.
- **T2 — phone remote (HTTP over the tailnet).** A paired phone is a subordinate
  of the desktop user; its capability mask narrows what it may ask for.
- **T3 — browser bridge (native messaging + loopback companion).** The extension
  is untrusted input; every frame is signed and sequence-bound.
- **T4 — local OS/user account.** Out of scope as an attacker model: code running
  as the user can read the database directly.
- **T5 — release supply chain.** Dependencies and artifacts must be pinned.
- **T6 — third-party content.** Provider pages are never trusted; no credentials
  are extracted and no DRM/security control is bypassed.

## Entry points, threats and controls

| Surface | STRIDE | Control (verified in code and tests) |
|---|---|---|
| QUIC `HelloAuth` | Spoofing, Replay | Ed25519 signature over the room challenge; `AuthReplayGuard` spends `device_id:nonce` for the invite lifetime; session generation and room id checked before any event is applied (`network/quic.rs`, `validate_handshake`, `validate_provider_sequence`) |
| QUIC event bus | Spoofing, Information disclosure | Events are forwarded only after authentication; playback/provider/chat frames are bound to the sender seat and monotonic sequence (`handle_request`); an unauthenticated peer receives nothing (`an_unauthenticated_peer_never_receives_room_events`) |
| QUIC connections | DoS | `MAX_CONCURRENT_CONNECTIONS = MAX_GUESTS + 8`, 10 s `AUTH_DEADLINE`, removed members are refused for the life of the room (`remove_member`) |
| Media transfer | Tampering | Per-chunk BLAKE3 plus whole-file verification against the manifest (MP-054) |
| Phone pairing | Spoofing, Brute force | Six-digit code, 5 attempts per code, 10 failures per peer per 60 s, code TTL, `MAX_DEVICES = 8` |
| Phone requests | Elevation, Information disclosure | Bearer token hashed at rest (SHA-256), capability mask honoured per command, room-state commands refused without a room |
| Phone HTTP parser | DoS | 8 KiB head + 16 KiB body caps, whole-request deadline, bounded worker pool (MP-075) |
| Phone reachability | Spoofing (DNS rebinding), CSRF | `Host` must be the bound tailnet address or loopback and any `Origin` must match it (MP-076) |
| Companion frames | Spoofing, Replay, Tampering | Full-payload MAC bound to kind + sequence, persisted sequence with worker-suspension recovery, 32 KiB frame cap, protocol v2 gate, tab binding, 4 s command TTL, four constrained capabilities |
| Social sync | Spoofing (forged ownership), Information disclosure | The host accepts only records the authenticated sender owns (MP-072); a guest remains subject to its own share policy |
| Episode control | Elevation | Only the host's `EpisodeAdvance` is applied (MP-073) |
| Supply chain | Tampering | Pinned locks; `pnpm audit` and `cargo audit` clean; release checksums are pinned |

## Confirmed defects (reproduced, fixed, regression-tested)

| ID | Sev | Defect | Test that pins it |
|---|---|---|---|
| MP-072 | High | The host merged a guest's `SocialSync` verbatim: a guest could store history rows attributed to a third device and tombstones that overwrite another participant's rows — forged provenance and one participant's consent authorising another's data | `app_runtime::m13_group_runtime::host_drops_social_records_a_guest_cannot_own` |
| MP-073 | High | Any authenticated guest's `EpisodeAdvance` was applied by every participant (the branch never checked the sender), letting a guest move the room | `app_runtime::m13_group_runtime::a_guest_cannot_advance_the_episode` |
| MP-074 | High | The phone token never expired at authentication; idle devices were purged only when the server started, so a lost phone kept access while the desktop ran | `app_runtime::mobile::tests::a_phone_idle_past_the_window_is_refused_and_forgotten` |
| MP-075 | Medium | The phone server answered serially and each socket read restarted its timeout: one silent or trickling client held the listener indefinitely | `a_silent_client_does_not_hold_the_listener`, `a_trickling_client_is_cut_off_at_the_deadline` |
| MP-076 | Medium | The phone server answered any `Host`/`Origin`: after a DNS rebind a foreign page could act same-origin, and any site on the phone could post pairing attempts | `a_rebound_host_or_foreign_origin_is_refused` |
| MP-051a | Low | `curve25519-dalek 4.1.3` (RUSTSEC-2026-0620, AVX-512 backend) | `cargo audit` clean after `ed25519-dalek 3.0.0` → `curve25519-dalek 5.1.0` |

## Residual-risk register

Accepted, with the reason and what would reopen it.

| Ref | Sev | Risk | Why accepted | Revisit when |
|---|---|---|---|---|
| R-01 | Low | The companion listener is still serial with per-read timeouts; a local process could hold it | Loopback only, one consumer (the extension), and the same-user attacker model already owns the database | the bridge must serve more than one client |
| R-02 | Low | Watchlist entries still merge with a peer-supplied `added_by_device_id` | Response list is room-scoped and carries no private history; impact is a wrong attribution on a shared list | watchlists become private or leave the room |
| R-03 | Low | The phone page keeps its bearer token in `localStorage` and shows the room invite code | Phone is the owner's paired device; token is bounded by tailnet address, regenerable, and now expires after 30 idle days | phone page is exposed beyond the tailnet |
| R-04 | Low | Capability revocation takes effect on the next request, not mid-frame | The window is one in-flight request; every handler re-checks the mask on entry | commands become long-running |
| R-05 | Low | Guest↔guest call-signal addressing is allowed within the room | Both ends are authenticated room members; no bypass of host authority was found | signalling gains privileged actions |
| R-06 | Low | `MP-052` history blobs (an old session transcript with an expired invite link) remain in Git history | Rewriting history needs the owner's decision and is not done unilaterally | owner approves a rewrite |
| R-07 | Low | `pnpm audit`/`cargo audit` reflect the advisory DB at audit time | Advice is point-in-time; locks are pinned | release cut |

## Verification for this audit

- `cargo +1.98.0 fmt --all -- --check` and
  `cargo +1.98.0 clippy --all-targets --all-features --offline -- -D warnings` — clean.
- `cargo test --lib --offline -- --test-threads=1` — see the batch report for the count.
- `npx vitest run`, `npx tsc --noEmit`, `npx eslint . --max-warnings=0`, `npm run build`.
- `pnpm audit --prod` and `pnpm audit` — no known vulnerabilities.
- `cargo audit --file Cargo.lock` — no vulnerabilities (12 yanked-crate warnings remain).
- `gitleaks detect` over a `git archive` of the tracked tree — 8 hits, all
  deliberately fake test vectors in `room/invite.rs` and
  `extension/test-vectors/companion-signing.json`; no credential. A full-tree
  scan also hits compiled artifacts under `target/`, which are not source.
