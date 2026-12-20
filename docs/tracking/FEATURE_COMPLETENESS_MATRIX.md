# Movie Party — Feature Completeness Matrix

Created 2026-12-09 by batch M0A. Statuses use the evidence classes from
`MASTER_ROADMAP.md`. "Verified" always means: named test or physical run on
this machine. PRD phase references in brackets.

## Core cinema

| Feature | PRD phase | Status | Evidence |
|---|---|---|---|
| Local playback (libmpv) incl. seek/pause/EOF | 3 | IMPLEMENTED AND VERIFIED | `real_range_server_playback_test`, `real_audio_test`, `real_eof_detection_test` |
| Hardware/native-surface render | 3 | IMPLEMENTED AND VERIFIED (macOS) | `real_native_surface_e2e`, `real_sw_render_test` |
| Local media identification | 4 | IMPLEMENTED BUT NOT PHYSICALLY VERIFIED | automated suites |
| SQLite local storage + migrations | 0 | IMPLEMENTED AND VERIFIED | bundled rusqlite; migration tests |
| Diagnostics metadata (version, protocol) | 0 | IMPLEMENTED AND VERIFIED (wire) | M16A: `AppMetadata` serialises camelCase; `metadata_serialises_the_camel_case_keys_the_frontend_reads`; Settings shows a Build row |
| Build provenance (Git SHA) | 0 | IMPLEMENTED AND VERIFIED (build script) | `build.rs` embeds `MOVIE_PARTY_GIT_SHA`; rendered in Settings → Diagnostics |
| Cinema UI (theatre view, overlays) | 11 | IMPLEMENTED BUT NOT PHYSICALLY VERIFIED | vitest component tests only |
| Audio/subtitle track selection (embedded tracks) | 3 | IMPLEMENTED AND VERIFIED (single machine, real runtime) | M16: `LocalPlayer::tracks` + `playback_tracks`/`select_playback_track`; `real_native_surface_e2e::bundled_libmpv_reports_and_switches_real_tracks_through_production_player` reads and switches a real track through libmpv; MP-055. Two-device independence not exercised |
| Subtitle style reaches the picture | 3, 11 | IMPLEMENTED AND VERIFIED (single machine, real runtime) | M16 fix of MP-067: `set_playback_subtitle_style` now applies properties to the live player; same e2e asserts `sub-scale` accepted and an unknown property refused |

## Networking & synchronization

| Feature | PRD phase | Status | Evidence |
|---|---|---|---|
| Tailscale detection/connect | 1 | IMPLEMENTED BUT NOT PHYSICALLY VERIFIED | `tailscale_probe` loopback; no real tailnet run (MP-020) |
| QUIC transport | 1 | IMPLEMENTED BUT NOT PHYSICALLY VERIFIED | loopback framing tests; authentication gate proven (MP-031) |
| Sync state machine + consensus | 2, 7 | IMPLEMENTED BUT NOT PHYSICALLY VERIFIED | 1341 lib tests (M23A count); two-device run outstanding |
| Strict local sync / drift guard | 7, 8 | IMPLEMENTED BUT NOT PHYSICALLY VERIFIED | ADV fixes MP-001/002/048; physical proof outstanding |
| P2P file transfer | 5 | IMPLEMENTED BUT NOT PHYSICALLY VERIFIED | transfer acceptance tests on loopback |
| Cache-backed streaming | 6 | IMPLEMENTED AND VERIFIED (loopback) | range-server tests |
| Network-aware preload | 8 | IMPLEMENTED BUT NOT PHYSICALLY VERIFIED | unit tests |
| Scheduling | 9 | IMPLEMENTED BUT NOT PHYSICALLY VERIFIED | schedule acceptance tests |
| Chat & reactions | 12 | IMPLEMENTED BUT NOT PHYSICALLY VERIFIED | vitest + Rust suites |
| Ghost & privacy modes | 13 | IMPLEMENTED BUT NOT PHYSICALLY VERIFIED | acceptance tests §106/107 |
| Calling (QUIC) + adaptive camera | 14, 15 | IMPLEMENTED BUT NOT PHYSICALLY VERIFIED | call transport tests |

## Providers

| Feature | PRD phase | Status | Evidence |
|---|---|---|---|
| Managed Chrome launcher/profiles | 16 | IMPLEMENTED AND VERIFIED (macOS, automated) | chrome suites; Y1 live-verified |
| Browser extension (MV3) + companion host | 16 | IMPLEMENTED AND VERIFIED (protocol) | 1 companion-host acceptance test (M23A re-count; previously recorded as 6); extension vitest (48 passed); physical pairing outstanding |
| YouTube adapter + IFrame driver | 18 | IMPLEMENTED AND VERIFIED (macOS, real page once) | Y1 LIVE-VERIFIED 2026-10-26 |
| Netflix adapter | 17, 19 | IMPLEMENTED BUT NOT PHYSICALLY VERIFIED | S-rows BLOCKED (MP-021) |
| Prime Video adapter | 17, 19 | IMPLEMENTED BUT NOT PHYSICALLY VERIFIED | S-rows BLOCKED |
| JioHotstar adapter | 17, 19 | IMPLEMENTED BUT NOT PHYSICALLY VERIFIED | S-rows BLOCKED |
| Generic link adapter | 17 | PARTIALLY IMPLEMENTED | single-visible-tab design; refuses to guess; catalogue-vs-error signal (S11) UNVERIFIED |
| Provider Shared (screen capture) | 20, 21, 23–25 | GATED OFF (NOT IMPLEMENTED for V1) | `shared_available: false` at `providers/sync.rs:316`; MP-013 |

## Release engineering

| Feature | PRD phase | Status | Evidence |
|---|---|---|---|
| macOS build (release) | 0 | IMPLEMENTED AND VERIFIED (M22A RC) | release build from the M22A commit; bundle, resources, embedded SHA and codesign inspected (`docs/M22A_REPORT.md`) |
| Windows build (CI) | 0 | IMPLEMENTED BUT NOT PHYSICALLY VERIFIED | CI run `35508509335` green 2026-10; no human Windows use |
| Version consistency gate | — | IMPLEMENTED AND VERIFIED | `release.yml` needs `version-consistency.yml` (MP-045) |
| DLL integrity pinning | — | IMPLEMENTED AND VERIFIED | SHA-256 refusal in workflows (MP-046) |
| Signing | 32 | PARTIALLY IMPLEMENTED | ad-hoc only for the app (`signingIdentity: "-"`); release manifests are Ed25519-signed by the owner key (M22A) |
| Notarization | 32 | NOT IMPLEMENTED | needs Apple Developer ID (MP-014) |
| Auto-updater | 32 | NOT IMPLEMENTED (deliberate) | no `tauri-plugin-updater`; manual update with a signed manifest (`docs/RELEASE_INTEGRITY.md`) |
| Signed release manifest | 32 | IMPLEMENTED AND VERIFIED (locally) | `scripts/release/manifest.mjs`: sign/verify exercised, tamper and unsigned cases refused; CI job wired (MP-063: needs the owner's key) |
| Release test gates | — | IMPLEMENTED | `release-gates.yml` required by `release.yml`, `build.yml`, `rc-build.yml` (MP-062) |
| Browser companion packaging | 12 | IMPLEMENTED (automated) | app binary serves native messaging; both manifests + Windows `HKCU` keys (MP-060); physical pairing outstanding |
| Resilience/chaos suites | 28 | IMPLEMENTED AND VERIFIED (loopback) | chaos tests §103 |
| 10 Mbps certification | 29 | NOT IMPLEMENTED | MP-023 |
| Cross-platform regression pass | 30 | PARTIALLY IMPLEMENTED | CI green; no physical Windows/macOS pair run |

## Licensing & attribution

| Feature | PRD phase | Status | Evidence |
|---|---|---|---|
| TMDB attribution in the UI | — | IMPLEMENTED AND VERIFIED (source contract) | M17: home wall + watchlist search carry the required sentence; three source-contract tests in `watchlistContracts.test.ts` (MP-066) |
| Third-party notice bundle | — | IMPLEMENTED AND VERIFIED (M22A) | `scripts/release/generate-notices.mjs` (562 crates, 229 npm packages) writes `src-tauri/third-party/THIRD_PARTY_NOTICES.md`; bundled as a resource and asserted present in the built `.app` (MP-064) |

## Post-V1 backlog (must not interfere with V1)

Hardware encoding [22] · Automatic quality control [26] · vBrowser R&D [27] ·
V2 possibilities [§112]. Tracked in `MASTER_ROADMAP.md` as M11; none may be
started while M0–M10 acceptance criteria are open.

### M34A current observations

| Feature | Current verification | Known limit |
|---|---|---|
| Discovery, Home schedules and history error handling | Distinct states verified in ordinary local regression fixtures (R-261/262) | Physical label/pointer/accessibility walkthrough remains open. |
| Companion worker status and toggle receipt | Isolated shipped popup verifies truthful rejected status/unlink (R-263) | Not an installed or connected-provider acceptance. |
| App performance styles and Cinema keys | Three scoped preferences, persisted boot/theme, bounded polling/stats, shared command guards (R-264/265) | No compositor-speed claim, no change to quality or provider capability. |
